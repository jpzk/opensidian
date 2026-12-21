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
use opensidian_core::bookmarks::{self as bm, BmNode};
use opensidian_core::filerec::is_note;
use opensidian_core::{appcfg, appearance, clock, datefmt, graphcfg, outline, pasteimg, props, qscreate, query, settings, themes, vaultzip, wsmgr, ErrKind};
use opensidian_core::vault::norm;
use opensidian_core::Vault;
use serde_json::{json, Value};

use opensidian_core::i18n;
use opensidian_core::render::{reading_block_lines, render_with, render_with_br};

use crate::canvas;
use crate::embeds::WebEmbeds;
use crate::filehist;
use crate::table;
use opensidian_core::bases::cmdedit::{convert_item, formula_check};

/// create_note collision (the desktop EXISTS string the UI matches)
pub const EXISTS: &str = "exists";
/// R24 vault trash (desktop TRASH_DIR)
pub const TRASH_DIR: &str = ".trash";
/// the machine-scoped settings file inside the cfg store (desktop ~/.opensidian.json)
pub const CFG_FILE: &str = "opensidian.json";
/// R28.1 the layout, in Obsidian's own file inside the vault
pub const WS_FILE: &str = ".obsidian/workspace.json";
/// bases_cell: the disk is not the bytes the cell commit read (desktop CELL_CONFLICT)
pub const BASES_CELL_CONFLICT: &str = "conflict";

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
    /// Bases P6 (desktop watcher::Change.files, SPEC §4.5): non-note files (`.base`, a CSV
    /// export) by vault path WITH the extension, so another tab's open base re-reads its
    /// definition (D-5 reapply) instead of only re-querying
    pub files: FileChange,
}

/// desktop watcher::FileChange
#[derive(Default, Debug, PartialEq)]
pub struct FileChange {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub modified: Vec<String>,
    pub renamed: Vec<(String, String)>,
}

impl FileChange {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.modified.is_empty() && self.renamed.is_empty()
    }
}

impl Change {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.modified.is_empty() && self.renamed.is_empty() && self.files.is_empty()
    }
    pub fn to_json(&self) -> Value {
        let f = &self.files;
        json!({ "added": self.added, "removed": self.removed, "modified": self.modified, "renamed": self.renamed,
                "files": { "added": f.added, "removed": f.removed, "modified": f.modified, "renamed": f.renamed } })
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
    /// the MACHINE-scoped ui settings (desktop ~/.opensidian.json): theme, sidebar_w,
    /// rside_tab, hotkeys. Persisted to `cfg_store` (OPFS app/opensidian.json) when
    /// the front end binds one, else kept for the page's lifetime (tests).
    cfg: RefCell<Value>,
    cfg_store: Option<Box<dyn Vault>>,
    /// OS file drops staged by the shim (drop_stage), consumed by attach_files / drop_into
    drops: crate::drop::Drops,
    /// Bases P6: open-base handles + the vault snapshot the queries run on (crate::bases)
    bases: crate::bases::Bases,
}

/// desktop main.rs LS: the key of the per-vault records in the machine settings
const LS: &str = "localStorage";

/// a new vault id, 16 hex digits like the desktop's (8 random bytes there). It only has to differ from
/// the ids of other vaults in the same machine settings, and on web there is one vault per origin; it is
/// not a secret, so the clock through splitmix64 is enough.
fn mint_vault_id() -> String {
    let mut z = clock::now_ms().wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    format!("{:016x}", z ^ (z >> 31))
}

pub fn unsupported(cmd: &str) -> String {
    format!("{}{cmd}", table::UNSUPPORTED_PREFIX)
}

/// the web build's part of the Settings model (core settings::Overlay): no Keychain pane (no OS
/// keychain), no plugin API row (no community plugins), no Window corners row (the browser draws
/// the window); the version row's Check for updates answers with the service-worker note (ui/main.js)
pub const WEB_OVERLAY: settings::Overlay = settings::Overlay {
    version_label: concat!("Version ", env!("CARGO_PKG_VERSION")),
    version_desc: settings::VERSION_DESC_WEB,
    api_label: None,
    window_corners: false,
    keychain: false,
    auto_updates: false, // the update check is native-only (goal wasm-merge3): no row, no command
};

/// the Settings pane model served by settings_model (parsed once)
pub fn web_model() -> settings::Model {
    static M: std::sync::OnceLock<(Vec<settings::NavEntry>, Vec<settings::Row>)> = std::sync::OnceLock::new();
    let (nav, rows) = M.get_or_init(|| (settings::parse_nav(&WEB_OVERLAY), settings::parse_rows(&WEB_OVERLAY)));
    settings::model_of(nav, rows)
}

fn arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| format!("missing string argument `{key}`"))
}

fn flag(args: &Value, key: &str) -> Result<bool, String> {
    args.get(key).and_then(Value::as_bool).ok_or_else(|| format!("missing boolean argument `{key}`"))
}

/// a required row index (bookmarks pane)
fn ix_arg(args: &Value, key: &str) -> Result<usize, String> {
    args.get(key).and_then(Value::as_u64).map(|x| x as usize).ok_or_else(|| format!("missing number argument `{key}`"))
}

/// an optional row index (absent / null = top level)
fn opt_ix(args: &Value, key: &str) -> Option<usize> {
    args.get(key).and_then(Value::as_u64).map(|x| x as usize)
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
        Backend { vault, label: label.to_string(), index: RefCell::new(ix), changed: RefCell::default(), cfg: RefCell::new(json!({})), cfg_store: None, drops: Default::default(), bases: Default::default() }
    }

    /// Re-walk the vault (after an import replaced its files).
    pub async fn reindex(&self) {
        let ix = Index::build_from(&*self.vault).await;
        *self.index.borrow_mut() = ix;
    }

    /// Bind the store of the machine-scoped settings and load them (an absent /
    /// unparsable / non-object file = no settings, like a missing ~/.opensidian.json).
    pub async fn set_cfg_store(&mut self, store: Box<dyn Vault>) {
        let v = store
            .read_string(CFG_FILE)
            .await
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        *self.cfg.borrow_mut() = v;
        self.cfg_store = Some(store);
    }

    fn cfg_get(&self, key: &str) -> Value {
        self.cfg.borrow().get(key).cloned().unwrap_or(Value::Null)
    }

    /// desktop cfg_set: one key, the file rewritten whole
    async fn cfg_set(&self, key: &str, val: Value) -> Result<Value, String> {
        let body = {
            let mut c = self.cfg.borrow_mut();
            if let Some(o) = c.as_object_mut() {
                o.insert(key.into(), val);
            }
            serde_json::to_string_pretty(&*c).map_err(|e| e.to_string())?
        };
        if let Some(s) = &self.cfg_store {
            s.write(CFG_FILE, body.as_bytes()).await.map_err(|e| e.to_string())?;
        }
        Ok(Value::Null)
    }

    /// a vault-scoped write armed in another vault is stale (desktop write_workspace /
    /// set_graph_settings guard; on the web the vault is the label vault_get reports)
    fn same_vault(&self, args: &Value, what: &str) -> Result<(), String> {
        let v = arg(args, "vault")?;
        if v != self.label {
            return Err(format!("stale {what} write: serialized from {v}, current vault is {}", self.label));
        }
        Ok(())
    }

    /// .obsidian/bookmarks.json as the core tree (absent / unreadable = empty; the
    /// web has no pre-Obsidian dotfile to migrate)
    async fn bm_tree(&self) -> Vec<BmNode> {
        self.vault.read_string(bm::BM_FILE).await.map(|b| bm::parse_bm_tree(&b)).unwrap_or_default()
    }

    /// desktop write_bm_tree: top-level keys we do not author are kept
    async fn bm_write(&self, tree: &[BmNode]) -> Result<(), String> {
        let top = bm::top_extra_of(&self.vault.read_string(bm::BM_FILE).await.unwrap_or_default());
        self.vault.mkdir(".obsidian").await.map_err(|e| e.to_string())?;
        self.vault.write(bm::BM_FILE, bm::bm_emit(tree, &top).as_bytes()).await.map_err(|e| e.to_string())
    }

    /// desktop bm_apply: read, edit, write, repaint rows (a refused edit writes nothing)
    async fn bm_apply(&self, f: impl FnOnce(&mut Vec<BmNode>) -> Result<(), String>) -> Result<Value, String> {
        let mut t = self.bm_tree().await;
        f(&mut t)?;
        self.bm_write(&t).await?;
        Ok(json!(bm::bm_rows_of(&t)))
    }

    /// R9.8 a renamed / moved note takes its bookmark with it (best-effort; no
    /// bookmarks file = nothing to follow, nothing created)
    async fn bm_follow_rename(&self, old: &str, new: &str) {
        if old == new || !matches!(self.vault.stat(bm::BM_FILE).await, Ok(Some(m)) if !m.is_dir) {
            return;
        }
        let mut t = self.bm_tree().await;
        if bm::bm_rename_walk(&mut t, old, new) {
            let _ = self.bm_write(&t).await;
        }
    }

    /// issue #31: a renamed / moved canvas (a vault PATH, with extension) takes its
    /// bookmarks along (desktop rename_bookmark_path_in, best-effort)
    async fn bm_follow_path_rename(&self, old: &str, new: &str) {
        if old == new || !matches!(self.vault.stat(bm::BM_FILE).await, Ok(Some(m)) if !m.is_dir) {
            return;
        }
        let mut t = self.bm_tree().await;
        if bm::bm_rename_path_walk(&mut t, old, new) {
            let _ = self.bm_write(&t).await;
        }
    }

    pub fn vault(&self) -> &dyn Vault {
        &*self.vault
    }

    /// the vault this backend serves (unit tests read the bytes a command wrote)
    #[cfg(test)]
    pub fn vault_ref(&self) -> &dyn Vault {
        &*self.vault
    }

    /// Drain the notes written since the last call (None: nothing changed).
    pub fn take_change(&self) -> Option<Change> {
        let c = std::mem::take(&mut *self.changed.borrow_mut());
        (!c.is_empty()).then_some(c)
    }

    /* ---- vault import / export (core vaultzip) ------------------------------
       The browser vault is not a folder the user can reach, so these are the way
       in and out. An import replaces files behind the index: the result carries a
       watcher-shaped `change` that the shim emits on THIS page as vault-changed
       and broadcasts to the other tabs (window.__OS_WEB.externalChange). */

    /// Import a .zip (merge: same paths are overwritten; replace: the vault is
    /// emptied first, only once the archive parsed and holds a file).
    pub async fn import_zip(&self, zip: &[u8], replace: bool) -> Result<Value, String> {
        let before = self.note_set();
        let rep = vaultzip::import_zip(&*self.vault, zip, replace).await?;
        Ok(self.after_import(before, rep).await)
    }

    /// Import picked / dropped files (webkitRelativePath "Folder/a.md"; the
    /// shared folder name is stripped like a zip's).
    pub async fn import_items(&self, items: Vec<vaultzip::Item>, replace: bool) -> Result<Value, String> {
        let before = self.note_set();
        let rep = vaultzip::import_items(&*self.vault, items, replace).await?;
        Ok(self.after_import(before, rep).await)
    }

    /// The whole vault as a .zip, under one folder named like the vault.
    pub async fn export_zip(&self) -> Result<Vec<u8>, String> {
        let root = self.label.rsplit('/').next().unwrap_or("vault").to_string();
        vaultzip::export_vault(&*self.vault, &root).await.map_err(|e| e.to_string())
    }

    fn note_set(&self) -> std::collections::BTreeSet<String> {
        self.index.borrow().names().iter().cloned().collect()
    }

    async fn after_import(&self, before: std::collections::BTreeSet<String>, rep: vaultzip::Report) -> Value {
        self.reindex().await;
        let after = self.note_set();
        let written: std::collections::BTreeSet<&str> = rep.written.iter().filter_map(|p| p.strip_suffix(".md")).collect();
        let change = Change {
            added: after.difference(&before).cloned().collect(),
            removed: before.difference(&after).cloned().collect(),
            modified: before.intersection(&after).filter(|n| written.contains(n.as_str())).cloned().collect(),
            renamed: Vec::new(),
            // an imported .base may be open in this or another tab: D-5 reapply (desktop files.modified)
            files: FileChange { modified: rep.written.iter().filter(|p| !p.ends_with(".md")).cloned().collect(), ..FileChange::default() },
        };
        json!({
            "written": rep.written.len(),
            "dirs": rep.dirs,
            "skipped": rep.skipped.iter().map(|(p, r)| [p, r]).collect::<Vec<_>>(),
            "change": change.to_json(),
        })
    }

    /// The File recovery store: the app store bound (a bare test backend has none)
    /// and the core plugin on in this vault.
    async fn hist(&self) -> Option<filehist::Hist<'_>> {
        let st = self.cfg_store.as_deref()?;
        let settings = filehist::config(&*self.vault).await?;
        Some(filehist::Hist { st, vault: &*self.vault, settings })
    }

    /// the modal's queries: an error while File recovery is off (desktop hist_bg)
    async fn hist_on(&self) -> Result<filehist::Hist<'_>, String> {
        self.hist().await.ok_or_else(|| "file recovery is off".to_string())
    }

    /// The app wrote the note at `p` (best effort, like the desktop hooks: history
    /// never fails a save).
    async fn hist_saved(&self, p: &str) {
        if let Some(h) = self.hist().await {
            let _ = h.saved(p, clock::now_ms()).await;
        }
    }

    /// `p` is about to be trashed / moved: its pending edit is stored first.
    async fn hist_leaving(&self, p: &str) {
        if let Some(h) = self.hist().await {
            let _ = h.leaving(p, clock::now_ms()).await;
        }
    }

    /// a non-note file this page wrote (vault path with its extension): Change.files
    fn mark_file(&self, path: &str, existed: bool) {
        let mut c = self.changed.borrow_mut();
        if !existed {
            Change::push(&mut c.files.added, path)
        } else if !c.files.added.iter().any(|x| x == path) {
            Change::push(&mut c.files.modified, path)
        }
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
                self.hist_saved(&p).await;
                self.index.borrow_mut().upsert(&n, content);
                self.mark_written(&n, existed);
                // as-encode (#503, refs #474): the UI reads { stamp, bytes } (the desktop
                // WriteRes). No file stamps on the web (stamp null = "written", as the old
                // null result was); bytes = the UTF-8 size that went down
                Ok(json!({"stamp": Value::Null, "bytes": content.len()}))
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
            // goal wasm-wsm (strict check): the reading view's block map alone (desktop block_lines)
            "block_lines" => Ok(json!(reading_block_lines(arg(args, "content")?))),
            // live-preview batch render (desktop render_blocks): every block against the same note list
            "render_blocks" => {
                let blocks: Vec<String> = serde_json::from_value(args.get("blocks").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("invalid argument `blocks`: {e}"))?;
                let ix = self.index.borrow();
                Ok(json!(blocks.iter().map(|b| render_with(&WebEmbeds, b, ix.names(), ix.images(), false)).collect::<Vec<_>>()))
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
            // ---- P4 bookmarks: .obsidian/bookmarks.json through the core model the desktop uses
            "bookmark_rows" => Ok(json!(bm::bm_rows_of(&self.bm_tree().await))),
            "list_bookmarks" => Ok(json!(bm::names_of(&self.bm_tree().await))),
            "toggle_bookmark" => {
                let name = arg(args, "name")?;
                let opt = |k: &str| args.get(k).and_then(Value::as_bool) == Some(true);
                let mut t = self.bm_tree().await;
                if opt("folder") {
                    // 0.9.9 #579: a folder toggles by its vault folder path (core bm_toggle_folder_in)
                    bm::bm_toggle_folder_in(&mut t, name)?;
                } else if opt("path") {
                    bm::bm_toggle_path_in(&mut t, name)?;
                } else if opt("pdf") {
                    bm::bm_drop_first_path(&mut t, name);
                } else {
                    bm::bm_toggle_in(&mut t, name);
                }
                self.bm_write(&t).await?;
                Ok(json!(bm::names_of(&t)))
            }
            // 0.9.9 #579/#588: a moved folder takes its folder bookmarks along (desktop bm_folder_moved, core
            // bm_folder_moved_walk); nothing bookmarked under it / no bookmarks file = false, no write
            "bm_folder_moved" => {
                let (old, new) = (arg(args, "old")?, arg(args, "new")?);
                if !bm::bm_is_folder_path(old) || !bm::bm_is_folder_path(new) {
                    return Err("not a vault folder path".to_string());
                }
                if old == new || !matches!(self.vault.stat(bm::BM_FILE).await, Ok(Some(m)) if !m.is_dir) {
                    return Ok(json!(false));
                }
                let mut t = self.bm_tree().await;
                if !bm::bm_folder_moved_walk(&mut t, old, new) {
                    return Ok(json!(false));
                }
                self.bm_write(&t).await?;
                Ok(json!(true))
            }
            "bm_group_new" => self.bm_apply(|t| bm::bm_group_new_in(t, opt_ix(args, "parent"))).await,
            "bm_group_rename" => {
                let (ix, title) = (ix_arg(args, "ix")?, arg(args, "title")?);
                self.bm_apply(|t| bm::bm_group_rename_in(t, ix, title)).await
            }
            "bm_title" => {
                let (ix, title) = (ix_arg(args, "ix")?, arg(args, "title")?);
                self.bm_apply(|t| bm::bm_title_in(t, ix, title)).await
            }
            "bm_group_delete" => {
                let ix = ix_arg(args, "ix")?;
                self.bm_apply(|t| bm::bm_group_delete_in(t, ix)).await
            }
            "bm_remove" => {
                let ix = ix_arg(args, "ix")?;
                self.bm_apply(|t| bm::bm_remove_in(t, ix)).await
            }
            "bm_move" => {
                let ix = ix_arg(args, "ix")?;
                self.bm_apply(|t| bm::bm_move_in_tree(t, ix, opt_ix(args, "into"))).await
            }
            "bm_add" => {
                let name = arg(args, "name")?;
                let title = args.get("title").and_then(Value::as_str);
                self.bm_apply(|t| bm::bm_add_in(t, opt_ix(args, "into"), name, title)).await
            }
            "bm_drag" => {
                let (ix, pos) = (ix_arg(args, "ix")?, ix_arg(args, "pos")?);
                self.bm_apply(|t| bm::bm_drag_in_tree(t, ix, opt_ix(args, "parent"), pos)).await
            }
            "bm_add_at" => {
                let (pos, name) = (ix_arg(args, "pos")?, arg(args, "name")?);
                self.bm_apply(|t| bm::bm_add_at_in(t, opt_ix(args, "parent"), pos, name)).await
            }
            "bm_add_view" => {
                let item = args.get("item").cloned().unwrap_or(Value::Null);
                let title = args.get("title").and_then(Value::as_str);
                self.bm_apply(|t| bm::bm_add_view_in(t, opt_ix(args, "into"), &item, title)).await
            }
            "bm_add_view_at" => {
                let pos = ix_arg(args, "pos")?;
                let item = args.get("item").cloned().unwrap_or(Value::Null);
                self.bm_apply(|t| bm::bm_add_view_at_in(t, opt_ix(args, "parent"), pos, &item)).await
            }
            "bm_graph_patch" => {
                let ctime = args.get("ctime").and_then(Value::as_number).cloned();
                let title = args.get("title").and_then(Value::as_str);
                let lg = flag(args, "lg")?;
                let map = |k: &str| args.get(k).and_then(Value::as_object).cloned().unwrap_or_default();
                let (opts, lopts) = (map("opts"), map("lopts"));
                self.bm_apply(|t| bm::bm_graph_patch_in(t, ctime.as_ref(), title, lg, &opts, &lopts)).await
            }
            // ---- P4 vault-scoped settings in .obsidian (Obsidian's files)
            "readable_line_length" => {
                // default ON when absent (desktop readable_line_length_in)
                let s = self.vault.read_string(".obsidian/app.json").await.unwrap_or_default();
                Ok(json!(serde_json::from_str::<Value>(&s).ok().and_then(|v| v.get("readableLineLength").and_then(Value::as_bool)).unwrap_or(true)))
            }
            // the Settings pane model (core settings, web overlay) or, with `vcfg`, one read / merge of
            // canvas / core-plugins / daily-notes / file-recovery / hotkeys .json (desktop settings_model)
            "settings_model" => match args.get("vcfg").filter(|v| !v.is_null()) {
                None => serde_json::to_value(web_model()).map_err(|e| e.to_string()),
                Some(v) => {
                    let req: settings::VaultCfg = serde_json::from_value(v.clone()).map_err(|e| format!("invalid args `vcfg`: {e}"))?;
                    self.vcfg(&req).await
                }
            },
            "graph_settings" => Ok(graphcfg::settings_of(self.vault.read_string(graphcfg::GRAPH_REL).await.ok().as_deref())),
            "set_graph_settings" => {
                self.same_vault(args, "graph settings")?;
                let patch = args.get("patch").cloned().unwrap_or(Value::Null);
                graphcfg::check_patch(&patch)?;
                let cur = match self.vault.read_string(graphcfg::GRAPH_REL).await {
                    Ok(s) => s,
                    Err(e) if e.kind == ErrKind::NotFound => String::new(),
                    Err(e) => return Err(format!("{}: {e} — refusing to overwrite it", graphcfg::GRAPH_REL)),
                };
                let body = graphcfg::merge_patch(&cur, &patch)?;
                self.vault.mkdir(".obsidian").await.map_err(|e| e.to_string())?;
                self.vault.write(graphcfg::GRAPH_REL, body.as_bytes()).await.map_err(|e| e.to_string())?;
                Ok(Value::Null)
            }
            // R28.13 a missing / unparsable layout is ABSENT (null), never an error
            "read_workspace" => Ok(self
                .vault
                .read_string(WS_FILE)
                .await
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .unwrap_or(Value::Null)),
            "write_workspace" => {
                self.same_vault(args, "layout")?;
                let layout = args.get("layout").ok_or("missing argument `layout`")?;
                self.vault.mkdir(".obsidian").await.map_err(|e| e.to_string())?;
                self.vault.write(WS_FILE, layout.to_string().as_bytes()).await.map_err(|e| e.to_string())?;
                Ok(Value::Null)
            }
            // #94 Workspaces (named layouts) in .obsidian/workspaces.json: the desktop wsm_* commands over
            // OPFS, same core wsmgr model + checks. Reads never fail (missing / corrupt = empty list, null).
            "wsm_list" => Ok(wsmgr::list(&wsmgr::read_v(&*self.vault).await)),
            "wsm_get" => Ok(wsmgr::get(&wsmgr::read_v(&*self.vault).await, arg(args, "name")?).unwrap_or(Value::Null)),
            "wsm_op" => {
                self.same_vault(args, "workspaces")?;
                let op = wsmgr::Op::parse(
                    arg(args, "op")?,
                    args.get("to").and_then(Value::as_str),
                    args.get("layout").filter(|v| !v.is_null()),
                )?;
                wsmgr::mutate_v(&*self.vault, op, arg(args, "name")?).await
            }
            // ---- P4 machine-scoped ui settings (desktop ~/.opensidian.json, rules in core appcfg)
            "get_theme" => Ok(json!(appcfg::theme_of(&self.cfg_get("theme")))),
            "set_theme" => {
                let t = arg(args, "theme")?;
                if !appcfg::theme_ok(t) {
                    return Ok(Value::Null);
                }
                self.cfg_set("theme", json!(t)).await
            }
            "get_sidebar_w" => Ok(json!(self.cfg_get("sidebar_w").as_u64())),
            "set_sidebar_w" => {
                let w = args.get("w").and_then(Value::as_u64).ok_or("missing number argument `w`")?;
                self.cfg_set("sidebar_w", json!(appcfg::sidebar_w_clamp(w))).await
            }
            /* vault_id / ls_get / ls_set (desktop main.rs): the per-vault "localStorage" records in the machine
               settings (here OPFS app/opensidian.json). The file explorer's folds and the Calendar core plugin
               (develop #515/#522: ON unless this vault stored enabled:false) read them at boot; without them the
               Calendar read failed and stayed off on web. One vault per origin: the id is keyed by its label. */
            "vault_id" => {
                let known = self.cfg_get("vault_ids").get(self.label.as_str()).and_then(Value::as_str).map(str::to_string);
                if let Some(id) = known {
                    return Ok(json!(id));
                }
                if !args.get("mint").and_then(Value::as_bool).unwrap_or(false) {
                    return Ok(Value::Null);
                }
                let id = mint_vault_id();
                let mut ids = self.cfg_get("vault_ids");
                if !ids.is_object() {
                    ids = json!({});
                }
                ids[self.label.as_str()] = json!(id);
                self.cfg_set("vault_ids", ids).await?;
                Ok(json!(id))
            }
            "ls_get" => Ok(self.cfg_get(LS).get(arg(args, "key")?).filter(|x| !x.is_null()).cloned().unwrap_or(Value::Null)),
            "ls_set" => {
                let key = arg(args, "key")?;
                if key.is_empty() || key.len() > 256 {
                    return Err("bad key".into());
                }
                let mut ls = self.cfg_get(LS);
                if !ls.is_object() {
                    ls = json!({});
                }
                ls[key] = args.get("value").cloned().unwrap_or(Value::Null);
                self.cfg_set(LS, ls).await
            }
            "get_rside_tab" => Ok(json!(self.cfg_get("rside_tab").as_str())),
            "set_rside_tab" => self.cfg_set("rside_tab", json!(arg(args, "tab")?)).await,
            "get_hotkeys" => Ok(appcfg::hotkeys_clean(self.cfg_get("hotkeys"))),
            "set_hotkeys" => self.cfg_set("hotkeys", appcfg::hotkeys_clean(args.get("map").cloned().unwrap_or(Value::Null))).await,
            // 0.9.9 #588 explorer folder operations: a moved folder's now-empty source is removed (desktop
            // remove_empty_dir_in: safe_rel name, a folder, removed only when EMPTY — never recursive)
            "remove_empty_dir" => {
                let name = arg(args, "name")?;
                let rel = norm(name).map_err(|_| "invalid folder name".to_string())?;
                if rel.is_empty() || rel.split('/').any(|c| c.starts_with('.')) {
                    return Err("invalid folder name".into());
                }
                match self.vault.stat(&rel).await {
                    Ok(Some(m)) if m.is_dir => {}
                    Ok(Some(_)) => return Err(format!("{name}: not a folder")),
                    Ok(None) => return Err(format!("{name}: not found")),
                    Err(e) => return Err(format!("{name}: {e}")),
                }
                if !self.vault.list(&rel).await.map_err(|e| format!("{name}: {e}"))?.is_empty() {
                    return Err(format!("{name}: directory not empty"));
                }
                self.vault.delete(&rel).await.map_err(|e| format!("{name}: {e}"))?;
                Ok(Value::Null)
            }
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
                self.hist_saved(&p).await;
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
                self.hist_saved(&p).await;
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
            // goal wasm-wsm: where the quick switcher creates a note (core qscreate, the desktop
            // qs_new_name rules). app.json is only read; the one folder `resolve` may probe
            // (newFileLocation "folder") is stat'ed in OPFS first. Err "" = nothing to create.
            "qs_new_name" => {
                let cfg = self.vault.read_string(".obsidian/app.json").await.ok()
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .unwrap_or(Value::Null);
                let dir = match qscreate::folder_path(&cfg) {
                    Some(f) if !f.split('/').any(|c| c.is_empty() || c.starts_with('.')) => {
                        matches!(self.vault.stat(f).await, Ok(Some(m)) if m.is_dir).then(|| f.to_string())
                    }
                    _ => None,
                };
                let active = args.get("active").and_then(Value::as_str);
                match qscreate::resolve(&cfg, arg(args, "query")?, active, &|f| dir.as_deref() == Some(f)) {
                    qscreate::QsName::Create(n) => Ok(json!(n)),
                    qscreate::QsName::Refused(m) => Err(m.to_string()),
                    qscreate::QsName::Empty => Err(String::new()),
                }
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
            /* Appearance > Font rows (desktop get_fonts / set_font, rules in core appearance): the font
               families, the accent, Window corners and the #538 Cursor style on the vault's
               .obsidian/appearance.json. A read never fails (unreadable = defaults); a write checks the
               value first, refuses a file it cannot parse, merges one key, skips a no-change write. */
            "get_fonts" => {
                let body = self.vault.read_string(appearance::APPEARANCE_REL).await.ok();
                Ok(Value::Object(appearance::fonts_of(&appearance::parse(body.as_deref()).unwrap_or_default())))
            }
            "set_font" => {
                let (key, val) = appearance::check(arg(args, "kind")?, arg(args, "value")?)?;
                let body = match self.vault.read_string(appearance::APPEARANCE_REL).await {
                    Ok(s) => Some(s),
                    Err(e) if e.kind == ErrKind::NotFound => None,
                    Err(e) => return Err(format!("appearance.json unreadable: {e}")),
                };
                let mut m = appearance::parse(body.as_deref())?;
                if appearance::merge(&mut m, key, val) {
                    self.vault.mkdir(".obsidian").await.map_err(|e| e.to_string())?;
                    self.vault.write(appearance::APPEARANCE_REL, appearance::serialize(&m).as_bytes()).await.map_err(|e| e.to_string())?;
                }
                Ok(Value::Null)
            }
            // goal wasm-wsm: Quick font size adjustment (Ctrl+wheel), the same appearance.json keys
            // through core appearance::quickfont_* (the desktop themefs delegates to them too)
            "get_quickfont" => {
                let body = self.vault.read_string(appearance::APPEARANCE_REL).await.ok();
                let (size, action) = appearance::quickfont_of(&appearance::parse(body.as_deref()).unwrap_or_default());
                Ok(json!({"size": size, "action": action}))
            }
            "set_quickfont" => {
                let size = match args.get("size") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(v.as_i64().ok_or("invalid argument `size`: not an integer")?),
                };
                let action = match args.get("action") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(v.as_bool().ok_or("invalid argument `action`: not a boolean")?),
                };
                let body = match self.vault.read_string(appearance::APPEARANCE_REL).await {
                    Ok(s) => Some(s),
                    Err(e) if e.kind == ErrKind::NotFound => None,
                    Err(e) => return Err(format!("appearance.json unreadable: {e}")),
                };
                let mut m = appearance::parse(body.as_deref())?;
                if appearance::quickfont_set(&mut m, size, action) {
                    self.vault.mkdir(".obsidian").await.map_err(|e| e.to_string())?;
                    self.vault.write(appearance::APPEARANCE_REL, appearance::serialize(&m).as_bytes()).await.map_err(|e| e.to_string())?;
                }
                Ok(Value::Null)
            }
            /* goal wasm-gaps: vault CSS themes + snippets (desktop themefs commands) through core themes.rs,
               the code the desktop uses: the same listing predicates, the same appearance.json key rules and
               EVERY stylesheet through the shared sanitize_css before it reaches the page. Same argument
               names (name / label / on) and answer shapes ({css, message, bridge, derivdef}) as desktop. */
            "themes_scan" => Ok(json!(themes::themes_scan_v(&*self.vault).await)),
            "theme_css" => Ok(json!(themes::theme_css_v(&*self.vault, arg(args, "name")?).await?)),
            "get_css_theme" => Ok(json!(themes::css_theme_v(&*self.vault).await)),
            "set_css_theme" => themes::set_css_theme_v(&*self.vault, arg(args, "name")?).await.map(|_| Value::Null),
            "snippets_scan" => Ok(json!(themes::list_snippets_v(&*self.vault).await)),
            "snippets_enabled" => Ok(json!(themes::enabled_snippets_v(&*self.vault).await)),
            "snippet_css" => Ok(json!(themes::snippet_css_v(&*self.vault, arg(args, "label")?).await?)),
            "set_snippet_enabled" => {
                themes::set_snippet_enabled_v(&*self.vault, arg(args, "label")?, flag(args, "on")?).await.map(|_| Value::Null)
            }
            // goal wasm-gaps: image paste (desktop paste_image, rules in core pasteimg)
            "paste_image" => self.paste_image(args).await,
            // R34.8 / linebreak: booleans of .obsidian/app.json, merged (never replaced)
            "link_consent" => Ok(json!(self.app_bool("alwaysUpdateLinks").await)),
            "set_link_consent" => self.set_app_key("alwaysUpdateLinks", Value::Bool(flag(args, "on")?)).await.map(|_| Value::Null),
            "strict_line_breaks" => Ok(json!(self.app_bool("strictLineBreaks").await)),
            "set_strict_line_breaks" => self.set_app_key("strictLineBreaks", Value::Bool(flag(args, "on")?)).await.map(|_| Value::Null),
            // goal fold-heading: Editor > "Fold heading", app.json foldHeading, ABSENT = ON (desktop fold_heading_in)
            "fold_heading" => Ok(json!(self.app_value("foldHeading").await.and_then(|v| v.as_bool()).unwrap_or(true))),
            "set_fold_heading" => self.set_app_key("foldHeading", Value::Bool(flag(args, "on")?)).await.map(|_| Value::Null),
            // #119 Properties: the mode lives in .obsidian/app.json, the types in
            // .obsidian/types.json (merged, never replaced); census + rename off the index
            "props_mode" => Ok(json!(props::mode_of(self.app_value("propertiesInDocument").await.as_ref()))),
            "set_props_mode" => {
                let mode = arg(args, "mode")?;
                if !props::MODES.contains(&mode) {
                    return Err(format!("unknown Properties in document mode {mode:?}"));
                }
                self.set_app_key("propertiesInDocument", json!(mode)).await.map(|_| Value::Null)
            }
            "props_types" => Ok(json!(props::types_from_json(&self.vault.read_string(props::TYPES_REL).await.unwrap_or_default()))),
            "set_prop_type" => {
                let cur = match self.vault.read_string(props::TYPES_REL).await {
                    Ok(s) => s,
                    Err(e) if e.kind == ErrKind::NotFound => String::new(),
                    Err(e) => return Err(format!("{}: {e} — refusing to overwrite it", props::TYPES_REL)),
                };
                let body = props::types_merged(&cur, arg(args, "name")?, args.get("ty").and_then(Value::as_str))?;
                self.vault.write(props::TYPES_REL, body.as_bytes()).await.map(|_| Value::Null).map_err(|e| e.to_string())
            }
            "props_notes" => Ok(json!(props::notes_with(self.index.borrow().docs().map(|(n, c, _)| (n, c)), arg(args, "key")?))),
            "props_index" => Ok(json!(props::census(self.index.borrow().docs().map(|(_, c, _)| c)))),
            // Canvas core plugin file I/O (crate::canvas); a moved canvas takes its bookmarks along
            "canvas_io" => {
                let (op, path) = (arg(args, "op")?, args.get("path").and_then(Value::as_str).unwrap_or(""));
                let data = args.get("data").and_then(Value::as_str);
                if matches!(op, "rename" | "trash") {
                    self.hist_leaving(path).await;
                }
                let r = canvas::op(&*self.vault, op, path, data).await;
                if op == "write" && r.is_ok() {
                    self.hist_saved(path).await;
                }
                if let (true, Ok(_), Some(to)) = (op == "rename", &r, data) {
                    self.bm_follow_path_rename(path, to).await;
                }
                r
            }
            // goal excal-core: the Excalidraw core plugin's plain .excalidraw I/O (crate::canvas::excal_op, desktop
            // canvasfs::excal_op); its network grant (excal_net_get / excal_net_set) is desktop-only (table.rs)
            "excal_io" => {
                let (op, path) = (arg(args, "op")?, args.get("path").and_then(Value::as_str).unwrap_or(""));
                canvas::excal_op(&*self.vault, op, path, args.get("data").and_then(Value::as_str)).await
            }
            // web-drop (docs/web/drop.md): an OS file drop the shim staged (drop_stage). attach_files is the
            // desktop command ui attachDrop calls (editor at the drop point, canvas file cards); drop_into is
            // web-only: the shim calls it for a drop on a file-explorer folder row (files land in that folder)
            "attach_files" => self.attach_files(arg(args, "note")?, arg(args, "ticket")?).await,
            "drop_into" => self.drop_into(arg(args, "dir")?, arg(args, "ticket")?).await,
            // no PDF parser/renderer on web (desktop's is hayro on a worker thread): answer what desktop
            // answers for missing/broken, None, so a ![[x.pdf]] embed (e.g. a dropped pdf) paints the one
            // placeholder instead of an unhandled rejection. No vault byte is read.
            "pdf_info" => {
                arg(args, "path")?;
                Ok(Value::Null)
            }
            "canvas_attach" => Ok(json!(canvas::attach(&*self.vault, arg(args, "path")?, arg(args, "dataB64")?).await?)),
            // File recovery core plugin (crate::filehist; store in the app store, outside the vault)
            "filehist_opened" => {
                let name = arg(args, "name")?;
                let rel = if !name.ends_with(".md") && is_note(name) { norm(name).ok() } else { note_path(name).ok().map(|(_, p)| p) };
                if let (Some(h), Some(rel)) = (self.hist().await, rel) {
                    let _ = h.opened(&rel, clock::now_ms()).await;
                }
                Ok(Value::Null)
            }
            "filehist_files" => Ok(json!(self.hist_on().await?.files(clock::now_ms()).await?)),
            "filehist_versions" => {
                let rows = self.hist_on().await?.versions(arg(args, "path")?, clock::now_ms()).await?;
                Ok(Value::Array(rows.iter().map(filehist::Row::to_json).collect()))
            }
            "filehist_read" => {
                let seq = args.get("seq").and_then(Value::as_u64).ok_or("missing number argument `seq`")?;
                let mut b = self.hist_on().await?.read(seq).await?;
                // `max`: only a char-boundary prefix (the modal's preview of a huge note)
                if let Some(m) = args.get("max").and_then(Value::as_u64).map(|m| m as usize).filter(|m| *m < b.len()) {
                    let mut cut = m;
                    while cut > 0 && (b[cut] & 0xc0) == 0x80 {
                        cut -= 1;
                    }
                    b.truncate(cut);
                }
                Ok(json!(String::from_utf8_lossy(&b)))
            }
            "filehist_diff" => {
                let seq = args.get("seq").and_then(Value::as_u64).ok_or("missing number argument `seq`")?;
                let d = self.hist_on().await?.diff(seq).await?;
                Ok(Value::Array(d.iter().map(|l| json!({ "op": l.op, "text": l.text })).collect()))
            }
            "filehist_restore" => {
                let seq = args.get("seq").and_then(Value::as_u64).ok_or("missing number argument `seq`")?;
                let as_path = args.get("asPath").and_then(Value::as_str);
                let (path, ts_ms) = self.hist_on().await?.restore(seq, as_path, clock::now_ms()).await?;
                if let Some(n) = path.strip_suffix(".md") {
                    if let Ok(text) = self.vault.read_string(&path).await {
                        let existed = self.index.borrow().content(n).is_some();
                        self.index.borrow_mut().upsert(n, &text);
                        self.mark_written(n, existed);
                    }
                }
                Ok(json!({ "path": path, "ts_ms": ts_ms }))
            }
            "filehist_clear" => self.hist_on().await?.clear().await.map(|_| Value::Null),
            // Bases P6 (crate::bases): the 19 desktop bases_* commands, one implementation with the desktop (core bases)
            "bases_cell" | "bases_close" | "bases_create" | "bases_csv" | "bases_csv_export" | "bases_edit" | "bases_filter_convert" | "bases_filter_rows" | "bases_formula_check" | "bases_list" | "bases_net_get" | "bases_net_set" | "bases_new_item" | "bases_open" | "bases_open_src" | "bases_query" | "bases_summary_preview" | "bases_view_conf" | "bases_warm" => self.bases_call(cmd, args).await,
            // Bases P6 acceptance 2: debug builds only (crate::selftest); web-only, not a desktop command
            #[cfg(debug_assertions)]
            "bases_selftest" => crate::selftest::bases_selftest(args),
            _ => Err(format!("not implemented on web yet: {cmd}")),
        }
    }

    /// Bases P6: the bases_* commands (crate::bases over this vault; desktop main.rs wrappers).
    /// `tz` = the UI's Intl zone (UTC when absent, as on the desktop); D-1: remote_ok is always
    /// false on the web (no consent dialog, no grant).
    async fn bases_call(&self, cmd: &str, args: &Value) -> Result<Value, String> {
        let v = &*self.vault;
        let b = &self.bases;
        let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);
        let n = |k: &str| args.get(k).and_then(Value::as_u64);
        let handle = || n("handle").ok_or_else(|| "missing number argument `handle`".to_string());
        let tz = s("tz").unwrap_or_else(|| "UTC".to_string());
        let now_ms = clock::now_ms() as f64;
        let (view, search, this) = (s("view"), s("search"), s("this"));
        let ask = |h: u64, from: usize, to: usize, fresh: bool| crate::bases::Ask {
            handle: h,
            view: view.as_deref(),
            this: this.as_deref(),
            from,
            to,
            search: search.as_deref().unwrap_or(""),
            tz: &tz,
            fresh,
            now_ms,
            remote_ok: false,
        };
        match cmd {
            "bases_open" | "bases_open_src" => {
                let mut j = if cmd == "bases_open" {
                    b.open(v, arg(args, "path")?, n("handle")).await?
                } else {
                    b.open_src(v, arg(args, "path")?, ix_arg(args, "nth")?, n("handle")).await?
                };
                if let (Some(from), Some(to), true) = (opt_ix(args, "from"), opt_ix(args, "to"), j["error"].is_null()) {
                    let h = j["handle"].as_u64().unwrap_or(0);
                    let a = crate::bases::Ask { this: None, search: "", ..ask(h, from, to, true) };
                    j["q"] = match b.query(v, &a).await {
                        Ok(q) => q,
                        Err(e) => json!({ "qerr": e }),
                    };
                }
                Ok(j)
            }
            "bases_query" => {
                let a = ask(handle()?, ix_arg(args, "from")?, ix_arg(args, "to")?, args.get("fresh").and_then(Value::as_bool).unwrap_or(false));
                b.query(v, &a).await
            }
            "bases_warm" => Ok(b.warm(v, &tz, now_ms, args.get("rescan").and_then(Value::as_bool).unwrap_or(false)).await),
            "bases_net_get" => Ok(json!({ "granted": false, "allowed": false, "remoteMedia": false })),
            "bases_net_set" => {
                flag(args, "on")?;
                Ok(json!(false))
            }
            "bases_list" => Ok(json!(crate::bases::Bases::list(v).await)),
            "bases_create" => {
                let p = crate::bases::Bases::create(v, s("folder").as_deref().unwrap_or("")).await?;
                self.mark_file(&p, false);
                Ok(json!(p))
            }
            "bases_edit" => {
                let h = handle()?;
                let src = b.src_of(h)?;
                let j = b.edit(v, h, args.get("op").unwrap_or(&Value::Null)).await?;
                if j["bytesWritten"].as_u64().unwrap_or(0) > 0 {
                    // the change feed (other tabs): a .base by path; a ```base fence = its note
                    match src.rel.strip_suffix(".md").filter(|_| src.fence.is_some()) {
                        Some(n) => {
                            let text = self.vault.read_string(&src.rel).await.unwrap_or_default();
                            self.index.borrow_mut().upsert(n, &text);
                            self.mark_written(n, true);
                        }
                        None => self.mark_file(&src.rel, true),
                    }
                }
                Ok(j)
            }
            "bases_filter_rows" => b.filter_rows(v, handle()?, ix_arg(args, "index")?).await,
            "bases_filter_convert" => convert_item(args.get("item").unwrap_or(&Value::Null), &crate::bases::types_of(v).await),
            "bases_formula_check" => Ok(formula_check(arg(args, "expr")?)),
            "bases_view_conf" => b.conf(v, handle()?, view.as_deref(), &tz, now_ms).await,
            "bases_summary_preview" => b.summary_preview(v, handle()?, view.as_deref(), arg(args, "col")?, &tz, now_ms).await,
            "bases_csv" => {
                let a = crate::bases::Ask { this: None, ..ask(handle()?, 0, 0, false) };
                b.csv(v, &a, args.get("tsv").and_then(Value::as_bool).unwrap_or(false)).await
            }
            "bases_csv_export" => {
                let a = crate::bases::Ask { this: None, ..ask(handle()?, 0, 0, false) };
                let p = b.csv_export(v, &a).await?;
                if let Some(path) = p.as_str() {
                    self.mark_file(path, false);
                }
                Ok(p)
            }
            "bases_new_item" => {
                // Kanban column create (P5a, SEM-30): `column` = {"v": <column value>}; null = plain New
                let column = args.get("column").filter(|c| !c.is_null());
                let j = b.new_item(v, handle()?, ix_arg(args, "index")?, s("name").as_deref(), s("fallback").as_deref().unwrap_or(""), column).await?;
                if let Some(p) = j["path"].as_str().and_then(|p| p.strip_suffix(".md")) {
                    let text = self.vault.read_string(&format!("{p}.md")).await.unwrap_or_default();
                    self.index.borrow_mut().upsert(p, &text);
                    self.mark_written(p, false);
                }
                Ok(j)
            }
            "bases_close" => {
                b.close(handle()?);
                Ok(Value::Null)
            }
            "bases_cell" => self.bases_cell(arg(args, "name")?, arg(args, "expect")?, arg(args, "content")?).await,
            _ => Err(format!("not implemented on web yet: {cmd}")),
        }
    }

    /// Bases P4 (SEM-17/39, desktop bases_cell_in): write the note only over the exact bytes the
    /// cell commit read; anything else on disk = "conflict", nothing written; content == expect =
    /// 0 bytes, no write.
    async fn bases_cell(&self, name: &str, expect: &str, content: &str) -> Result<Value, String> {
        let (n, p) = note_path(name)?;
        let disk = match self.vault.stat(&p).await {
            Ok(Some(m)) if !m.is_dir && m.size <= MAX_NOTE_BYTES => self.vault.read(&p).await.ok(),
            _ => None,
        };
        if disk.as_deref() != Some(expect.as_bytes()) {
            return Err(BASES_CELL_CONFLICT.into());
        }
        if content == expect {
            return Ok(json!({ "bytes": 0, "stamp": Value::Null }));
        }
        let existed = self.index.borrow().content(&n).is_some();
        self.vault.write(&p, content.as_bytes()).await.map_err(|e| e.to_string())?;
        self.hist_saved(&p).await;
        self.index.borrow_mut().upsert(&n, content);
        self.mark_written(&n, existed);
        Ok(json!({ "bytes": content.len(), "stamp": Value::Null }))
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
        self.hist_leaving(&op).await;
        self.vault.rename(&op, &np).await.map_err(|e| {
            if e.kind == ErrKind::Exists { "target exists".to_string() } else { e.to_string() }
        })?;
        let missing = self.index.borrow().content(&okey).is_none();
        let fallback = if missing { self.vault.read_string(&np).await.ok() } else { None };
        self.index.borrow_mut().move_key(&okey, &nkey, fallback);
        // R9.8 the bookmark follows the note (desktop move_note_in -> rename_bookmark_in)
        self.bm_follow_rename(&okey, &nkey).await;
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
                self.hist_saved(&p).await;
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
        self.hist_leaving(&p).await;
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

    /// one key of .obsidian/app.json (absent / unreadable / not JSON -> None)
    async fn app_value(&self, key: &str) -> Option<Value> {
        let s = self.vault.read_string(".obsidian/app.json").await.ok()?;
        serde_json::from_str::<Value>(&s).ok()?.get(key).cloned()
    }

    /// a boolean of .obsidian/app.json (absent / unreadable / not a bool -> false)

    /* ---- web-drop: OS file drops (crate::drop, rules in core::drop) ---------- */

    /// Stage one drop the shim read (wasm drop_stage) -> its one-shot ticket.
    pub fn drop_stage(&self, items: Vec<crate::drop::Item>) -> Result<String, String> {
        self.drops.stage(items)
    }

    /// desktop attach_files: the ticket is consumed FIRST (single use, whatever happens
    /// next, as desktop attach_ticket), then the requester is checked (desktop NoNote),
    /// then the files land in the attachment folder of .obsidian/app.json.
    async fn attach_files(&self, note: &str, ticket: &str) -> Result<Value, String> {
        let items = self.drops.take(ticket)?;
        if !self.drop_requester(note).await {
            return Err("open a note first".into());
        }
        let app = self.vault.read_string(".obsidian/app.json").await.ok();
        let (dir, notice) = opensidian_core::drop::attach_dir(app.as_deref());
        if !dir.is_empty() {
            match self.vault.stat(&dir).await {
                Ok(Some(m)) if m.is_dir => {}
                Ok(None) => self.vault.mkdir(&dir).await.map_err(|_| "the attachment folder is not inside the vault".to_string())?,
                _ => return Err("the attachment folder is not inside the vault".into()),
            }
        }
        Ok(self.landed(crate::drop::land(&*self.vault, &dir, items, notice).await).await)
    }

    /// goal wasm-gaps: desktop paste_image over OPFS. Same arguments (note, mime, data = base64, tm), same
    /// order of checks (base64 cap before decoding, then core pasteimg: type, cap, magic, stamp, note, folder,
    /// first free name), same answer {text, path}; the index learns the image so the embed resolves.
    async fn paste_image(&self, args: &Value) -> Result<Value, String> {
        let (note, mime, data) = (arg(args, "note")?, arg(args, "mime")?, arg(args, "data")?);
        let tm: datefmt::Tm = serde_json::from_value(args.get("tm").cloned().unwrap_or(Value::Null))
            .map_err(|e| format!("invalid argument `tm`: {e}"))?;
        pasteimg::b64_cap(data.len()).map_err(|e| e.say())?;
        let bytes = opensidian_core::b64::b64_decode(data).ok_or("the clipboard image is not valid base64")?;
        let st = pasteimg::stamp(&tm).map_err(|e| e.say())?;
        let app = self.vault.read_string(".obsidian/app.json").await.ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or(Value::Null);
        let (cfg, md) = pasteimg::app_cfg_of(&app);
        let imgs: Vec<String> = self.index.borrow().images().to_vec();
        let taken = |n: &str| imgs.iter().any(|p| p.rsplit('/').next() == Some(n));
        let rel = note_path(note).ok().map(|(_, p)| p);
        let p = pasteimg::paste_v(&*self.vault, rel.as_deref(), mime, &bytes, &st, &cfg, md, &taken).await.map_err(|e| e.say())?;
        self.index.borrow_mut().add_image(&p.path);
        Ok(json!(p))
    }

    /// the note (or board, canvas-drop's noteOf) a drop attaches to: an existing vault file
    async fn drop_requester(&self, note: &str) -> bool {
        let p = if note.ends_with(".canvas") {
            match opensidian_core::drop::safe_dir(note) {
                Some(p) if !p.is_empty() => p,
                _ => return false,
            }
        } else {
            match note_path(note) {
                Ok((_, p)) => p,
                Err(_) => return false,
            }
        };
        matches!(self.vault.stat(&p).await, Ok(Some(m)) if !m.is_dir)
    }

    /// web-only: the files of a drop on a file-explorer folder row land IN that folder
    /// (an existing, visible vault folder; "" = the root). No text is inserted anywhere.
    async fn drop_into(&self, dir: &str, ticket: &str) -> Result<Value, String> {
        let items = self.drops.take(ticket)?;
        let d = opensidian_core::drop::safe_dir(dir).ok_or("the folder is not inside the vault")?;
        if !d.is_empty() && !matches!(self.vault.stat(&d).await, Ok(Some(m)) if m.is_dir) {
            return Err(format!("{d}: no such folder"));
        }
        Ok(self.landed(crate::drop::land(&*self.vault, &d, items, None).await).await)
    }

    /// the index learns what landed (both renderers resolve embeds against it, R29.11)
    async fn landed(&self, l: crate::drop::Landed) -> Value {
        if !l.copied.is_empty() {
            self.reindex().await;
        }
        for n in &l.notes {
            self.mark_written(n, false);
        }
        l.to_json()
    }
    async fn app_bool(&self, key: &str) -> bool {
        self.app_value(key).await.and_then(|v| v.as_bool()).unwrap_or(false)
    }

    /// one string key of .obsidian/<file> (absent / unreadable / not a string -> None)
    async fn obsidian_str(&self, file: &str, key: &str) -> Option<String> {
        let s = self.vault.read_string(&format!(".obsidian/{file}")).await.ok()?;
        serde_json::from_str::<Value>(&s).ok()?.get(key)?.as_str().map(str::to_owned)
    }

    /// merge ONE key into .obsidian/app.json: the user's other keys are
    /// kept, and an app.json that is not a JSON object is refused, never replaced
    /// (desktop set_app_bool_in / set_props_mode_in)
    async fn set_app_key(&self, key: &str, val: Value) -> Result<(), String> {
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
        o.insert(key.into(), val);
        self.vault.mkdir(".obsidian").await.map_err(|e| e.to_string())?;
        self.vault.write(APP, v.to_string().as_bytes()).await.map_err(|e| e.to_string())
    }

    /// settings_model's vcfg over the Vault trait: the rules are core settings (same as the desktop
    /// vcfg_in); a read never fails (unreadable = {}), a write refuses a broken / over-1-MiB file
    async fn vcfg(&self, req: &settings::VaultCfg) -> Result<Value, String> {
        let rel = settings::vcfg_rel(&req.file)?;
        let Some(p) = settings::vcfg_patch(req)? else {
            return Ok(self.vcfg_load(rel).await.unwrap_or_else(|_| json!({})));
        };
        let (v, body) = settings::vcfg_merge(self.vcfg_load(rel).await?, p)?;
        self.vault.mkdir(".obsidian").await.map_err(|e| e.to_string())?;
        self.vault.write(rel, body.as_bytes()).await.map_err(|e| e.to_string())?;
        Ok(v)
    }

    /// one vault config file as an object (absent = {}); Err = broken / too big, never overwritten
    async fn vcfg_load(&self, rel: &str) -> Result<Value, String> {
        let body = match self.vault.read_string(rel).await {
            Ok(s) => s,
            Err(e) if e.kind == ErrKind::NotFound => String::new(),
            Err(e) => return Err(format!("{rel}: {e}")),
        };
        if body.len() > 1 << 20 {
            return Err(format!("{rel} is over 1 MiB — refusing it"));
        }
        settings::vcfg_parse(rel, &body)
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
        // pdf_info: the placeholder answer (None), never a rejection
        assert_eq!(call(&b, "pdf_info", json!({"path": "a.pdf"})), Ok(Value::Null));
    }

    /// goal wasm-merge3: the update check (#532/#545) is native-only — every update command is a
    /// handled rejection, and the Settings model has no automatic-check row
    #[test]
    fn update_check_is_unsupported_on_web() {
        let b = backend();
        for c in ["update_check", "update_auto", "update_dismiss", "update_auto_get", "update_auto_set"] {
            assert!(table::is_unsupported(c), "{c} is not in UNSUPPORTED");
            assert_eq!(call(&b, c, json!({})), Err(format!("unsupported on web: {c}")));
        }
        let m = call(&b, "settings_model", json!({})).unwrap();
        let rows = m["rows"].as_array().unwrap();
        assert!(!rows.iter().any(|r| r["key"] == "updateAuto" || r["label"] == settings::AUTO_UPDATES_LABEL), "the web model carries an update check row");
        assert!(rows.iter().any(|r| r["label"] == settings::CS_LABEL && r["enabled"] == true), "Cursor style row missing on web");
    }

    /// #538 Cursor style (and the other Appearance > Font rows) persist on web in the vault's
    /// .obsidian/appearance.json, like the desktop themefs get_fonts / set_font
    #[test]
    fn fonts_and_cursor_style_round_trip_in_appearance_json() {
        let b = backend();
        let f = call(&b, "get_fonts", json!({})).unwrap();
        assert_eq!((f["caret"].as_str(), f["corners"].as_str(), f["text"].as_str()), (Some("0"), Some("round"), Some("")));
        block_ready(b.vault.write(".obsidian/appearance.json", b"{\n  \"cssTheme\": \"Minimal\"\n}")).unwrap();
        assert_eq!(call(&b, "set_font", json!({"kind": "caret", "value": "5"})), Ok(Value::Null));
        assert_eq!(call(&b, "set_font", json!({"kind": "text", "value": "Inter"})), Ok(Value::Null));
        let f = call(&b, "get_fonts", json!({})).unwrap();
        assert_eq!((f["caret"].as_str(), f["text"].as_str()), (Some("5"), Some("Inter")));
        let body = block_ready(b.vault.read_string(".obsidian/appearance.json")).unwrap();
        assert_eq!(body, "{\n  \"cssTheme\": \"Minimal\",\n  \"opensidianCaretStyle\": 5,\n  \"textFontFamily\": \"Inter\"\n}");
        assert!(call(&b, "set_font", json!({"kind": "caret", "value": "9"})).is_err());
        assert!(call(&b, "set_font", json!({"kind": "accent", "value": "red"})).is_err());
        block_ready(b.vault.write(".obsidian/appearance.json", b"[1]")).unwrap();
        assert!(call(&b, "set_font", json!({"kind": "caret", "value": "1"})).is_err(), "a non-object appearance.json was written over");
        assert_eq!(block_ready(b.vault.read_string(".obsidian/appearance.json")).unwrap(), "[1]");
        assert_eq!(call(&b, "get_fonts", json!({})).unwrap()["caret"], "0");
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
        assert_eq!(call(&b, "write_note", json!({"name": "new/C", "content": "hi [[A]]"})), Ok(json!({"stamp": null, "bytes": 8})));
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

    #[test]
    fn p4_bookmarks_follow_renames_and_keep_unknown_keys() {
        let b = backend();
        assert_eq!(call(&b, "bookmark_rows", json!({})), Ok(json!([])));
        assert_eq!(call(&b, "toggle_bookmark", json!({"name": "A"})), Ok(json!(["A"])));
        let rows = call(&b, "bm_group_new", json!({"parent": null})).unwrap();
        assert_eq!(rows.as_array().map(Vec::len), Some(2), "{rows}");
        assert_eq!(rows[1]["kind"], "g");
        // a top-level key we do not author survives the next write
        let mut v: Value = serde_json::from_str(&block_ready(b.vault().read_string(".obsidian/bookmarks.json")).unwrap()).unwrap();
        v["future"] = json!(1);
        block_ready(b.vault().write(".obsidian/bookmarks.json", v.to_string().as_bytes())).unwrap();
        call(&b, "bm_group_rename", json!({"ix": 1, "title": "Work"})).unwrap();
        let v: Value = serde_json::from_str(&block_ready(b.vault().read_string(".obsidian/bookmarks.json")).unwrap()).unwrap();
        assert_eq!((v["future"].clone(), v["items"][0]["path"].clone(), v["items"][1]["title"].clone()), (json!(1), json!("A.md"), json!("Work")));
        assert!(v["items"][1]["ctime"].as_u64().is_some_and(|t| t > 0), "minted ctime {v}");
        // the bookmark follows a rename, in place
        call(&b, "rename_note", json!({"old": "A", "new": "A2"})).unwrap();
        assert_eq!(call(&b, "list_bookmarks", json!({})), Ok(json!(["A2"])));
        assert_eq!(call(&b, "toggle_bookmark", json!({"name": "A2"})), Ok(json!([])));
        assert!(call(&b, "bm_title", json!({"ix": 99, "title": "x"})).is_err());
    }

    // #94 Workspaces on web (goal wasm-wsm): wsm_list / wsm_get / wsm_op over the vault, desktop shapes
    #[test]
    fn workspaces_save_list_load_rename_delete() {
        let b = backend();
        let empty = json!({"names": [], "active": "", "corrupt": false});
        assert_eq!(call(&b, "wsm_list", json!({})), Ok(empty.clone()));
        assert_eq!(call(&b, "wsm_get", json!({"name": "w1"})), Ok(Value::Null));
        let lay = |f: &str| json!({"main": {"id": "m", "type": "split", "children": [{"id": "t", "type": "tabs", "children": [
            {"id": "l", "type": "leaf", "state": {"type": "markdown", "state": {"file": f}}}]}]}, "active": "l", "lastOpenFiles": [f]});
        let op = |o: &str, extra: Value| {
            let mut a = json!({"vault": "/opfs/vault", "op": o});
            a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            call(&b, "wsm_op", a)
        };
        assert!(call(&b, "wsm_op", json!({"vault": "/other", "op": "save", "name": "w1", "layout": lay("A.md")})).unwrap_err().contains("stale"));
        assert_eq!(op("save", json!({"name": "w1", "layout": lay("A.md")})).unwrap(), json!({"names": ["w1"], "active": "w1", "corrupt": false}));
        assert_eq!(op("save", json!({"name": "w2", "layout": lay("sub/B.md")})).unwrap()["names"], json!(["w1", "w2"]));
        assert_eq!(call(&b, "wsm_list", json!({})).unwrap(), json!({"names": ["w1", "w2"], "active": "w2", "corrupt": false}));
        let w1 = call(&b, "wsm_get", json!({"name": "w1"})).unwrap();
        assert_eq!(w1["main"]["children"][0]["children"][0]["state"]["state"]["file"], "A.md");
        assert!(w1.get("lastOpenFiles").is_none());
        assert_eq!(op("activate", json!({"name": "w1"})).unwrap()["active"], "w1");
        assert_eq!(op("save", json!({"name": "w3"})).unwrap_err(), "save: no layout");
        assert_eq!(op("rename", json!({"name": "w1", "to": "one"})).unwrap()["names"], json!(["one", "w2"]));
        assert!(op("rename", json!({"name": "one", "to": "w2"})).is_err());
        let r = op("delete", json!({"name": "one"})).unwrap();
        assert_eq!(r, json!({"names": ["w2"], "active": "", "corrupt": false}));
        // persisted in the vault, in stock's shape
        let v: Value = serde_json::from_str(&block_ready(b.vault().read_string(wsmgr::WSS_REL)).unwrap()).unwrap();
        assert_eq!(v["active"], "");
        assert!(v["workspaces"]["w2"]["main"].is_object());
        // a corrupt file lists as empty (corrupt: true) and is never overwritten
        block_ready(b.vault().write(wsmgr::WSS_REL, b"{half")).unwrap();
        assert_eq!(call(&b, "wsm_list", json!({})).unwrap()["corrupt"], true);
        assert_eq!(op("save", json!({"name": "w1", "layout": lay("A.md")})).unwrap_err(), wsmgr::WSS_CORRUPT);
        assert_eq!(block_ready(b.vault().read_string(wsmgr::WSS_REL)).unwrap(), "{half");
    }

    /// goal wasm-wsm: the commands the strict web-cmds-check found without an arm and that were
    /// trivial to port answer like the desktop; zoom_get is the zoom idle value
    #[test]
    fn strict_check_ports_answer_like_the_desktop() {
        let v = MemVault::default();
        block_ready(v.write("A.md", b"# A")).unwrap();
        block_ready(v.mkdir("Zettel")).unwrap();
        block_ready(v.write(".obsidian/app.json", br#"{"newFileLocation":"folder","newFileFolderPath":"/Zettel/","k":1}"#)).unwrap();
        let b = block_ready(Backend::open(Box::new(v), "/opfs/vault"));
        // qs_new_name: core qscreate rules; the folder exists in OPFS -> created there
        assert_eq!(call(&b, "qs_new_name", json!({"query": "N#h", "active": null})), Ok(json!("Zettel/N")));
        assert_eq!(call(&b, "qs_new_name", json!({"query": "x/y"})), Ok(json!("x/y")));
        assert_eq!(call(&b, "qs_new_name", json!({"query": "a:b"})), Err(qscreate::NOTICE_ILLEGAL.to_string()));
        assert_eq!(call(&b, "qs_new_name", json!({"query": " # "})), Err(String::new()));
        assert_eq!(block_ready(b.vault().read_string(".obsidian/app.json")).unwrap(),
            r#"{"newFileLocation":"folder","newFileFolderPath":"/Zettel/","k":1}"#, "app.json is only read");
        block_ready(b.vault().write(".obsidian/app.json", br#"{"newFileLocation":"folder","newFileFolderPath":"Inbox"}"#)).unwrap();
        assert_eq!(call(&b, "qs_new_name", json!({"query": "N"})), Ok(json!("N")), "a missing folder = the vault root");
        assert!(block_ready(b.vault().stat("Inbox")).unwrap().is_none(), "never mkdir'd");
        block_ready(b.vault().write(".obsidian/app.json", br#"{"newFileLocation":"current"}"#)).unwrap();
        assert_eq!(call(&b, "qs_new_name", json!({"query": "N", "active": "p/q/R"})), Ok(json!("p/q/N")));
        // quickfont: absent file = (16, on); a write merges, clamps, and a no-change write keeps the bytes
        assert_eq!(call(&b, "get_quickfont", json!({})), Ok(json!({"size": 16.0, "action": true})));
        assert_eq!(call(&b, "set_quickfont", json!({"size": 99, "action": false})), Ok(Value::Null));
        assert_eq!(call(&b, "get_quickfont", json!({})), Ok(json!({"size": 30.0, "action": false})));
        let before = block_ready(b.vault().read_string(appearance::APPEARANCE_REL)).unwrap();
        assert_eq!(before, "{\n  \"baseFontSize\": 30,\n  \"baseFontSizeAction\": false\n}");
        assert_eq!(call(&b, "set_quickfont", json!({"size": 30})), Ok(Value::Null));
        assert!(call(&b, "set_quickfont", json!({"size": "big"})).is_err());
        block_ready(b.vault().write(appearance::APPEARANCE_REL, b"[1]")).unwrap();
        assert!(call(&b, "set_quickfont", json!({"size": 12})).unwrap_err().contains("refusing"), "a non-object file is refused");
        // block_lines / render_blocks: the core renderer, same as render_view's map
        let content = "# H\n\npara\n";
        let rv = call(&b, "render_view", json!({"content": content})).unwrap();
        assert_eq!(call(&b, "block_lines", json!({"content": content})), Ok(rv[1].clone()));
        let r = call(&b, "render_blocks", json!({"blocks": ["see [[A]]", "**b**"]})).unwrap();
        assert_eq!(r.as_array().map(Vec::len), Some(2));
        assert!(r[1].as_str().unwrap().contains("<strong>b</strong>"), "{r}");
        assert!(call(&b, "render_blocks", json!({"blocks": 1})).is_err());
        assert_eq!(call(&b, "zoom_get", json!({})), call(&b, "zoom", json!({})));
        for c in ["media_read", "recent_vaults", "highlight_blocks", "i18n_state"] {
            assert_eq!(call(&b, c, json!({})), Err(format!("unsupported on web: {c}")));
        }
    }

    // 0.9.9 #579/#588 on web: folder bookmarks (toggle by path, follow a folder move) and remove_empty_dir
    #[test]
    fn folder_bookmarks_and_remove_empty_dir() {
        let b = backend();
        call(&b, "create_dir", json!({"name": "F/G"})).unwrap();
        assert_eq!(call(&b, "toggle_bookmark", json!({"name": "F", "folder": true})), Ok(json!([])));
        call(&b, "toggle_bookmark", json!({"name": "F/G", "folder": true})).unwrap();
        let rows = call(&b, "bookmark_rows", json!({})).unwrap();
        assert_eq!((rows[0]["name"].clone(), rows[0]["folder"].clone(), rows[0]["label"].clone()), (json!("F"), json!(true), json!("F")), "{rows}");
        for bad in ["../x", ".obsidian", "a/", "a\\b"] {
            assert!(call(&b, "toggle_bookmark", json!({"name": bad, "folder": true})).is_err(), "{bad} refused");
            assert!(call(&b, "bm_folder_moved", json!({"old": bad, "new": "Z"})).is_err(), "{bad} refused");
        }
        assert_eq!(call(&b, "bm_folder_moved", json!({"old": "F", "new": "Z/F"})), Ok(json!(true)));
        let v: Value = serde_json::from_str(&block_ready(b.vault().read_string(".obsidian/bookmarks.json")).unwrap()).unwrap();
        assert_eq!((v["items"][0]["type"].clone(), v["items"][0]["path"].clone(), v["items"][1]["path"].clone()), (json!("folder"), json!("Z/F"), json!("Z/F/G")));
        assert_eq!(call(&b, "bm_folder_moved", json!({"old": "Q", "new": "R"})), Ok(json!(false)));
        assert_eq!(call(&b, "toggle_bookmark", json!({"name": "Z/F", "folder": true})), Ok(json!([])));
        assert_eq!(call(&b, "bookmark_rows", json!({})).unwrap().as_array().map(Vec::len), Some(1));
        // remove_empty_dir: only an empty folder, never a note, never recursive, never a hidden / escaping name
        assert!(call(&b, "remove_empty_dir", json!({"name": "F"})).unwrap_err().contains("not empty"));
        assert!(call(&b, "remove_empty_dir", json!({"name": "A.md"})).is_err());
        for bad in ["", "../x", ".obsidian"] {
            assert!(call(&b, "remove_empty_dir", json!({"name": bad})).is_err(), "{bad:?}");
        }
        assert_eq!(call(&b, "remove_empty_dir", json!({"name": "F/G"})), Ok(Value::Null));
        assert!(block_ready(b.vault().stat("F/G")).unwrap().is_none());
        assert!(block_ready(b.vault().stat("F")).unwrap().is_some_and(|m| m.is_dir));
        assert!(block_ready(b.vault().stat(".obsidian/bookmarks.json")).unwrap().is_some());
    }

    #[test]
    fn p4_obsidian_files_and_machine_settings() {
        let mut b = backend();
        // workspace.json: absent = null; a stale write (other vault) is refused
        assert_eq!(call(&b, "read_workspace", json!({})), Ok(Value::Null));
        let lay = json!({"main": {"id": "m"}, "active": "x"});
        assert!(call(&b, "write_workspace", json!({"vault": "/other", "layout": lay})).unwrap_err().contains("stale"));
        call(&b, "write_workspace", json!({"vault": "/opfs/vault", "layout": lay})).unwrap();
        assert_eq!(call(&b, "read_workspace", json!({})), Ok(lay));
        block_ready(b.vault().write(WS_FILE, b"{half")).unwrap();
        assert_eq!(call(&b, "read_workspace", json!({})), Ok(Value::Null));
        // graph.json: merge, foreign keys kept, not-ours keys refused
        block_ready(b.vault().write(graphcfg::GRAPH_REL, br#"{"plugin":7}"#)).unwrap();
        call(&b, "set_graph_settings", json!({"vault": "/opfs/vault", "patch": {"repelStrength": 3, "showTags": true}})).unwrap();
        let g = call(&b, "graph_settings", json!({})).unwrap();
        assert_eq!((g["plugin"].clone(), g["repelStrength"].clone(), g["showTags"].clone()), (json!(7), json!(3), json!(true)));
        assert!(call(&b, "set_graph_settings", json!({"vault": "/opfs/vault", "patch": {"plugin": 1}})).unwrap_err().contains("not ours"));
        assert_eq!(call(&b, "readable_line_length", json!({})), Ok(json!(true)));
        // machine settings: rules shared with the desktop, persisted to the cfg store
        let store = MemVault::default();
        block_ready(store.write(CFG_FILE, br#"{"theme":"light","sidebar_w":400}"#)).unwrap();
        block_ready(b.set_cfg_store(Box::new(store)));
        assert_eq!(call(&b, "get_theme", json!({})), Ok(json!("light")));
        call(&b, "set_theme", json!({"theme": "neon"})).unwrap();
        assert_eq!(call(&b, "get_theme", json!({})), Ok(json!("light")));
        call(&b, "set_sidebar_w", json!({"w": 9000})).unwrap();
        assert_eq!(call(&b, "get_sidebar_w", json!({})), Ok(json!(600)));
        call(&b, "set_rside_tab", json!({"tab": "outline"})).unwrap();
        assert_eq!(call(&b, "get_rside_tab", json!({})), Ok(json!("outline")));
        call(&b, "set_hotkeys", json!({"map": {"a": [{"modifiers": ["Mod"], "key": "G"}], "b": [{"key": ""}]}})).unwrap();
        assert_eq!(call(&b, "get_hotkeys", json!({})), Ok(json!({"a": [{"modifiers": ["Mod"], "key": "G"}]})));
        // vault_id / ls_get / ls_set (the Calendar's on/off record, the explorer folds): read-only until minted,
        // one stable id, records persisted to the cfg store under "localStorage"
        assert_eq!(call(&b, "vault_id", json!({"mint": false})), Ok(Value::Null));
        let id = call(&b, "vault_id", json!({"mint": true})).unwrap();
        assert!(id.as_str().is_some_and(|s| s.len() == 16 && s.bytes().all(|c| c.is_ascii_hexdigit())), "{id}");
        assert_eq!(call(&b, "vault_id", json!({"mint": true})), Ok(id.clone()));
        assert_eq!(call(&b, "vault_id", json!({})), Ok(id.clone()));
        let k = format!("{}-calendar", id.as_str().unwrap());
        assert_eq!(call(&b, "ls_get", json!({"key": k})), Ok(Value::Null));
        call(&b, "ls_set", json!({"key": k, "value": {"enabled": false, "settings": {}}})).unwrap();
        assert_eq!(call(&b, "ls_get", json!({"key": k})), Ok(json!({"enabled": false, "settings": {}})));
        assert_eq!(call(&b, "ls_set", json!({"key": "", "value": 1})), Err("bad key".into()));
        assert!(call(&b, "ls_set", json!({"key": "x".repeat(257), "value": 1})).is_err());
        let saved: Value = serde_json::from_str(&block_ready(b.cfg_store.as_ref().unwrap().read_string(CFG_FILE)).unwrap()).unwrap();
        assert_eq!((saved["sidebar_w"].clone(), saved["rside_tab"].clone()), (json!(600), json!("outline")));
        assert_eq!((saved["vault_ids"]["/opfs/vault"].clone(), saved["localStorage"][k.as_str()]["enabled"].clone()), (id, json!(false)));
    }

    #[test]
    fn p5_export_then_import_round_trips_through_the_backend() {
        let src = backend();
        call(&src, "write_note", json!({"name": "sub/B", "content": "# B\nback to [[A]]"})).unwrap();
        call(&src, "set_strict_line_breaks", json!({"on": true})).unwrap();
        let zip = block_ready(src.export_zip()).unwrap();

        // a fresh browser vault (Welcome seeded) gets the export merged in
        let dst = block_ready(Backend::open(Box::new(MemVault::default()), "/opfs/vault"));
        assert_eq!(call(&dst, "list_notes", json!({})), Ok(json!([WELCOME_PATH.trim_end_matches(".md")])));
        let r = block_ready(dst.import_zip(&zip, false)).unwrap();
        assert_eq!(r["written"], json!(3), "{r}");
        assert_eq!(r["change"]["added"], json!(["A", "sub/B"]));
        assert_eq!(r["change"]["removed"], json!([]));
        assert_eq!(call(&dst, "list_notes", json!({})), Ok(json!(["A", "Welcome", "sub/B"])));
        assert_eq!(call(&dst, "read_note", json!({"name": "sub/B"})), call(&src, "read_note", json!({"name": "sub/B"})));
        // the index was rebuilt: backlinks resolve over the imported notes
        assert_eq!(call(&dst, "backlinks", json!({"name": "A"})), call(&src, "backlinks", json!({"name": "A"})));
        let a: Value = serde_json::from_str(&block_ready(dst.vault().read_string(".obsidian/app.json")).unwrap()).unwrap();
        let b: Value = serde_json::from_str(&block_ready(src.vault().read_string(".obsidian/app.json")).unwrap()).unwrap();
        assert_eq!(a, b, ".obsidian settings travel with the vault");

        // replace: Welcome is gone (removed), re-imported notes count as modified
        let r = block_ready(dst.import_zip(&zip, true)).unwrap();
        assert_eq!(r["change"]["removed"], json!(["Welcome"]));
        assert_eq!(r["change"]["modified"], json!(["A", "sub/B"]));
        assert_eq!(call(&dst, "list_notes", json!({})), Ok(json!(["A", "sub/B"])));

        // a picked folder (webkitRelativePath) lands at the vault root
        let items = vec![vaultzip::Item::file("Picked/New.md", b"# new".to_vec()), vaultzip::Item::file("Picked/x/y.png", vec![1, 2])];
        let r = block_ready(dst.import_items(items, false)).unwrap();
        assert_eq!(r["change"]["added"], json!(["New"]));
        assert_eq!(call(&dst, "list_images", json!({})), Ok(json!(["x/y.png"])));
        // a broken archive changes nothing
        assert!(block_ready(dst.import_zip(b"garbage", true)).is_err());
        assert_eq!(call(&dst, "list_notes", json!({})), Ok(json!(["A", "New", "sub/B"])));
    }

    #[test]
    fn p4_properties_and_canvas_persist_through_the_vault() {
        let b = backend();
        call(&b, "write_note", json!({"name": "A", "content": "---\nDue: 2026-01-01\ntags: [x, y]\n---\n# A"})).unwrap();
        call(&b, "write_note", json!({"name": "sub/B", "content": "---\ndue: 2026-02-02\n---\n# B"})).unwrap();
        // Properties in document: absent = visible; merged into app.json, other keys kept
        block_ready(b.vault().write(".obsidian/app.json", b"{\"keep\":1}")).unwrap();
        assert_eq!(call(&b, "props_mode", json!({})), Ok(json!("visible")));
        call(&b, "set_props_mode", json!({"mode": "source"})).unwrap();
        assert_eq!(call(&b, "props_mode", json!({})), Ok(json!("source")));
        assert!(call(&b, "set_props_mode", json!({"mode": "loud"})).is_err());
        let app: Value = serde_json::from_str(&block_ready(b.vault().read_string(".obsidian/app.json")).unwrap()).unwrap();
        assert_eq!(app, json!({"keep": 1, "propertiesInDocument": "source"}));
        // types.json: merge by lowercase name, unknown keys kept, a broken file refused
        block_ready(b.vault().write(props::TYPES_REL, b"{\"types\":{\"n\":\"number\"},\"other\":true}")).unwrap();
        call(&b, "set_prop_type", json!({"name": "Due", "ty": "date"})).unwrap();
        assert_eq!(call(&b, "props_types", json!({})), Ok(json!({"due": "date", "n": "number"})));
        call(&b, "set_prop_type", json!({"name": "n", "ty": null})).unwrap();
        assert_eq!(call(&b, "props_types", json!({})), Ok(json!({"due": "date"})));
        let t: Value = serde_json::from_str(&block_ready(b.vault().read_string(props::TYPES_REL)).unwrap()).unwrap();
        assert_eq!(t["other"], json!(true));
        block_ready(b.vault().write(props::TYPES_REL, b"garbage")).unwrap();
        assert!(call(&b, "set_prop_type", json!({"name": "x", "ty": "text"})).is_err());
        assert_eq!(block_ready(b.vault().read_string(props::TYPES_REL)).unwrap(), "garbage");
        // census and rename list off the index
        assert_eq!(call(&b, "props_notes", json!({"key": "due"})), Ok(json!(["A", "sub/B"])));
        let ix = call(&b, "props_index", json!({})).unwrap();
        let due = ix.as_array().unwrap().iter().find(|p| p["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("due"))).cloned().unwrap();
        assert_eq!(due["count"], json!(2));

        // canvas_io through the dispatcher; a renamed canvas takes its bookmark along
        block_ready(b.vault().write(".obsidian/bookmarks.json", b"{\"items\":[{\"type\":\"file\",\"path\":\"b.canvas\"}]}")).unwrap();
        call(&b, "canvas_io", json!({"op": "create", "path": "b.canvas", "data": "{\"nodes\":[{\"id\":\"1\"}]}"})).unwrap();
        assert_eq!(call(&b, "canvas_io", json!({"op": "read", "path": "b.canvas"})), Ok(json!("{\"nodes\":[{\"id\":\"1\"}]}")));
        call(&b, "canvas_io", json!({"op": "rename", "path": "b.canvas", "data": "sub/c.canvas"})).unwrap();
        assert_eq!(call(&b, "canvas_io", json!({"op": "list", "path": ""})), Ok(json!(["sub/c.canvas"])));
        let bmf = block_ready(b.vault().read_string(".obsidian/bookmarks.json")).unwrap();
        assert!(bmf.contains("sub/c.canvas") && !bmf.contains("\"b.canvas\""), "{bmf}");
        let png = opensidian_core::b64::b64_encode(b"\x89PNG\r\n\x1a\n");
        assert_eq!(call(&b, "canvas_attach", json!({"path": "sub/p.png", "dataB64": png})), Ok(json!("sub/p.png")));
        assert!(call(&b, "canvas_attach", json!({"path": "sub/p.png", "dataB64": png})).unwrap_err().starts_with("EEXIST"));
    }

    #[test]
    fn web_drop_attach_files_and_drop_into() {
        use crate::drop::Item;
        let b = backend();
        let it = |n: &str, d: &[u8]| Item { name: n.into(), size: d.len() as u64, dir: false, data: Some(d.to_vec()), over: None };
        block_ready(b.vault().write(".obsidian/app.json", br#"{"attachmentFolderPath":"att"}"#)).unwrap();
        block_ready(b.vault().write("att/i.png", b"old")).unwrap();
        block_ready(b.vault().write("B.canvas", br#"{"nodes":[]}"#)).unwrap();
        // editor: attachment folder per app.json, collision -> "i 1.png", md -> [[link]], index learns it
        let t = b.drop_stage(vec![it("i.png", b"new"), it("r.md", b"# r"), it("../x.png", b"x")]).unwrap();
        let a = call(&b, "attach_files", json!({"note": "A", "ticket": t})).unwrap();
        assert_eq!(a["text"], "![[i 1.png]]\n[[r]]");
        assert_eq!(a["copied"], json!(["att/i 1.png", "att/r.md"]));
        assert_eq!(a["refused"], json!(["../x.png: unsafe file name"]));
        assert_eq!(block_ready(b.vault().read("att/i.png")).unwrap(), b"old");
        assert!(call(&b, "list_images", json!({})).unwrap().as_array().unwrap().iter().any(|v| v == "att/i 1.png"));
        assert!(call(&b, "list_notes", json!({})).unwrap().as_array().unwrap().iter().any(|v| v == "att/r"));
        assert_eq!(b.take_change().map(|c| c.added), Some(vec!["att/r".to_string()]));
        // single use
        assert!(call(&b, "attach_files", json!({"note": "A", "ticket": t})).unwrap_err().contains("no longer available"));
        // no such note: refused, and the ticket is spent anyway (desktop attach_ticket order)
        let t = b.drop_stage(vec![it("j.png", b"j")]).unwrap();
        assert_eq!(call(&b, "attach_files", json!({"note": "../etc", "ticket": t})), Err("open a note first".into()));
        assert!(call(&b, "attach_files", json!({"note": "A", "ticket": t})).is_err());
        assert!(block_ready(b.vault().stat("att/j.png")).unwrap().is_none());
        // canvas requester (canvas-drop noteOf = the board path)
        let t = b.drop_stage(vec![it("c.pdf", b"%PDF-1.7")]).unwrap();
        assert_eq!(call(&b, "attach_files", json!({"note": "B.canvas", "ticket": t})).unwrap()["copied"], json!(["att/c.pdf"]));
        // explorer folder: into that folder, never a hidden / outside one
        let t = b.drop_stage(vec![it("k.png", b"k")]).unwrap();
        assert_eq!(call(&b, "drop_into", json!({"dir": "sub", "ticket": t})).unwrap()["copied"], json!(["sub/k.png"]));
        for bad in [".obsidian", "../x", "sub/../..", ".trash"] {
            let t = b.drop_stage(vec![it("k.png", b"k")]).unwrap();
            assert!(call(&b, "drop_into", json!({"dir": bad, "ticket": t})).is_err(), "{bad}");
        }
        let t = b.drop_stage(vec![it("k.png", b"k")]).unwrap();
        assert!(call(&b, "drop_into", json!({"dir": "nope", "ticket": t})).is_err());
        // a hidden attachment folder in app.json falls back to the root, with the notice
        block_ready(b.vault().write(".obsidian/app.json", br#"{"attachmentFolderPath":".obsidian"}"#)).unwrap();
        let t = b.drop_stage(vec![it("m.png", b"m")]).unwrap();
        let a = call(&b, "attach_files", json!({"note": "A", "ticket": t})).unwrap();
        assert_eq!(a["copied"], json!(["m.png"]));
        assert!(a["refused"][0].as_str().unwrap().contains("not supported"));
        assert!(block_ready(b.vault().list(".obsidian")).unwrap().iter().all(|e| !e.name.ends_with(".png")));
    }

    #[test]
    fn p4_file_history_snapshots_in_the_app_store_and_restores() {
        let mut b = backend();
        // no app store bound = no history (the modal's queries say so, hooks stay silent)
        assert_eq!(call(&b, "filehist_files", json!({})), Err("file recovery is off".to_string()));
        call(&b, "write_note", json!({"name": "A", "content": "v1"})).unwrap();
        block_ready(b.set_cfg_store(Box::new(MemVault::default())));
        block_ready(b.vault().write(filehist::SETTINGS_REL, br#"{"intervalMinutes":0,"keepDays":7}"#)).unwrap();
        call(&b, "filehist_opened", json!({"name": "A"})).unwrap();
        call(&b, "write_note", json!({"name": "A", "content": "v1\nv2"})).unwrap();
        assert_eq!(call(&b, "filehist_files", json!({})), Ok(json!(["A.md"])));
        let rows = call(&b, "filehist_versions", json!({"path": "A.md"})).unwrap();
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let (new, old) = (rows[0]["seq"].as_u64().unwrap(), rows[1]["seq"].as_u64().unwrap());
        assert_eq!(rows[0]["len"], json!(5));
        assert_eq!(call(&b, "filehist_read", json!({"seq": old})), Ok(json!("v1")));
        assert_eq!(call(&b, "filehist_read", json!({"seq": new, "max": 3})), Ok(json!("v1\n")));
        assert_eq!(call(&b, "filehist_diff", json!({"seq": new})), Ok(json!([{"op": "eq", "text": "v1"}, {"op": "ins", "text": "v2"}])));
        // the store is outside the vault: nothing under the vault, the app store has it
        assert!(block_ready(b.vault().stat(filehist::DIR)).unwrap().is_none());
        assert!(block_ready(b.cfg_store.as_ref().unwrap().stat(filehist::INDEX)).unwrap().is_some());
        // restore writes the file back and reindexes it
        let _ = b.take_change();
        let r = call(&b, "filehist_restore", json!({"seq": old})).unwrap();
        assert_eq!(r["path"], json!("A.md"));
        assert_eq!(call(&b, "read_note", json!({"name": "A"})), Ok(json!("v1")));
        assert_eq!(b.take_change().unwrap().modified, vec!["A".to_string()]);
        // a trashed note keeps its rows; restore asPath recreates it elsewhere
        call(&b, "delete_note", json!({"name": "A"})).unwrap();
        assert_eq!(call(&b, "filehist_files", json!({})), Ok(json!(["A.md"])));
        call(&b, "filehist_restore", json!({"seq": new, "asPath": "B2.md"})).unwrap();
        assert_eq!(call(&b, "read_note", json!({"name": "B2"})), Ok(json!("v1\nv2")));
        // a canvas write gets a row too; plugin switched off = the queries refuse
        call(&b, "canvas_io", json!({"op": "create", "path": "c.canvas", "data": "{}"})).unwrap();
        call(&b, "canvas_io", json!({"op": "write", "path": "c.canvas", "data": "{\"nodes\":[]}"})).unwrap();
        assert_eq!(call(&b, "filehist_files", json!({})), Ok(json!(["A.md", "B2.md", "c.canvas"])));
        block_ready(b.vault().write(filehist::CORE_PLUGINS_REL, br#"{"file-recovery":false}"#)).unwrap();
        assert_eq!(call(&b, "filehist_versions", json!({"path": "A.md"})), Err("file recovery is off".to_string()));
        block_ready(b.vault().write(filehist::CORE_PLUGINS_REL, b"{}")).unwrap();
        call(&b, "filehist_clear", json!({})).unwrap();
        assert_eq!(call(&b, "filehist_files", json!({})), Ok(json!([])));
    }

    #[test]
    fn p4_settings_model_and_vault_config_files_persist_through_the_vault() {
        let b = backend();
        // the pane model: the desktop table with the web overlay (no Keychain pane / plugin API row)
        let m = call(&b, "settings_model", json!({})).unwrap();
        let nav: Vec<&str> = m["nav"].as_array().unwrap().iter().map(|n| n["id"].as_str().unwrap()).collect();
        assert!(nav.contains(&"general") && nav.contains(&"hotkeys") && !nav.contains(&"keychain"), "{nav:?}");
        let rows = m["rows"].as_array().unwrap();
        assert_eq!(m["counts"]["rows"], json!(rows.len()));
        assert_eq!(rows[0]["label"], json!(concat!("Version ", env!("CARGO_PKG_VERSION"))));
        assert_eq!(rows[0]["action"], json!("check_updates"));
        assert!(rows.iter().all(|r| r["tab"] != json!("keychain") && !r["label"].as_str().unwrap().starts_with("Plugin API")));
        assert_eq!(call(&b, "settings_model", json!({"vcfg": null})).unwrap(), m, "vcfg null = the model");
        // vcfg: read (absent = {}), merge keeping stock's keys, 2-space JSON, refusals leave the file alone
        let vc = |file: &str, patch: Option<Value>| match patch {
            Some(p) => json!({"vcfg": {"file": file, "patch": p}}),
            None => json!({"vcfg": {"file": file}}),
        };
        assert_eq!(call(&b, "settings_model", vc("canvas", None)), Ok(json!({})));
        block_ready(b.vault().write(".obsidian/canvas.json", br#"{"stockOnly": 7}"#)).unwrap();
        let v = call(&b, "settings_model", vc("canvas", Some(json!({"snapToGrid": false})))).unwrap();
        assert_eq!(v, json!({"stockOnly": 7, "snapToGrid": false}));
        assert_eq!(block_ready(b.vault().read_string(".obsidian/canvas.json")).unwrap(), "{\n  \"stockOnly\": 7,\n  \"snapToGrid\": false\n}");
        assert!(call(&b, "settings_model", vc("canvas", Some(json!({"stockOnly": 1})))).unwrap_err().contains("not ours"));
        assert!(call(&b, "settings_model", vc("hotkeys", Some(json!({"x:y": []})))).is_err(), "hotkeys.json is read-only");
        assert!(call(&b, "settings_model", vc("app", None)).is_err());
        // a broken file reads as {} and is never overwritten
        block_ready(b.vault().write(".obsidian/daily-notes.json", b"{broken")).unwrap();
        assert_eq!(call(&b, "settings_model", vc("daily-notes", None)), Ok(json!({})));
        assert!(call(&b, "settings_model", vc("daily-notes", Some(json!({"autorun": true})))).is_err());
        assert_eq!(block_ready(b.vault().read_string(".obsidian/daily-notes.json")).unwrap(), "{broken");
        // the File recovery switch + settings written here are what the web history store reads
        call(&b, "settings_model", vc("file-recovery", Some(json!({"intervalMinutes": 2, "keepDays": 3})))).unwrap();
        call(&b, "settings_model", vc("core-plugins", Some(json!({"file-recovery": false})))).unwrap();
        assert_eq!(block_ready(filehist::config(b.vault())), None);
        call(&b, "settings_model", vc("core-plugins", Some(json!({"file-recovery": true})))).unwrap();
        let s = block_ready(filehist::config(b.vault())).unwrap();
        assert_eq!((s.interval_minutes, s.keep_days), (2.0, 3.0));
    }

    // goal wasm-gaps: vault CSS themes + snippets and image paste, served from core like the desktop
    #[test]
    fn themes_snippets_and_paste_like_the_desktop() {
        let b = backend();
        let w = |p: &str, s: &str| block_ready(b.vault().write(p, s.as_bytes())).unwrap();
        // nothing there: silent normal, nothing created
        assert_eq!(call(&b, "themes_scan", json!({})), Ok(json!({"listed": [], "excluded": []})));
        assert_eq!(call(&b, "snippets_scan", json!({})), Ok(json!([])));
        assert_eq!(call(&b, "get_css_theme", json!({})), Ok(json!("")));
        assert_eq!(call(&b, "snippets_enabled", json!({})), Ok(json!([])));
        w(".obsidian/themes/Ink/manifest.json", r#"{"name":"Ink","version":"1.0.0"}"#);
        w(".obsidian/themes/Ink/theme.css", "body.theme-dark{--background-primary:#102030;-webkit-mask-image:url(m.svg)}");
        w(".obsidian/themes/Bad/manifest.json", r#"{"name":"Other"}"#);
        w(".obsidian/snippets/red.css", "@import url(\"https://example.invalid/x.css\");\n.markdown-rendered{color:red}");
        w(".obsidian/snippets/wide.css", ".markdown-source-view{max-width:none}");
        let s = call(&b, "themes_scan", json!({})).unwrap();
        assert_eq!(s["listed"], json!(["Ink"]));
        assert_eq!(s["excluded"][0]["message"], json!("theme Bad: name \"Other\" != directory \"Bad\""));
        let t = call(&b, "theme_css", json!({"name": "Ink"})).unwrap();
        assert_eq!(t["css"], json!("body.theme-dark{--background-primary:#102030;}"), "the shared sanitizer stripped the mask");
        assert_eq!(t["message"], json!(themes::mask_strip_message("theme Ink", 1)));
        assert!(t["bridge"].as_str().unwrap().contains("--bg-base: var(--background-primary);"));
        assert!(t["derivdef"].as_str().unwrap().contains("--modal-background"));
        assert!(call(&b, "theme_css", json!({"name": "../Ink"})).unwrap_err().contains("refused"));
        assert_eq!(call(&b, "set_css_theme", json!({"name": "Ink"})), Ok(Value::Null));
        assert_eq!(call(&b, "get_css_theme", json!({})), Ok(json!("Ink")));
        assert_eq!(call(&b, "snippets_scan", json!({})), Ok(json!(["red", "wide"])));
        let r = call(&b, "snippet_css", json!({"label": "red"})).unwrap();
        assert_eq!(r, json!({"css": "@import url(\"https://example.invalid/x.css\");\n.markdown-rendered{color:red}", "message": null, "bridge": null, "derivdef": null}));
        assert_eq!(call(&b, "set_snippet_enabled", json!({"label": "wide", "on": true})), Ok(Value::Null));
        assert_eq!(call(&b, "set_snippet_enabled", json!({"label": "red", "on": true})), Ok(Value::Null));
        assert_eq!(call(&b, "snippets_enabled", json!({})), Ok(json!(["wide", "red"])));
        call(&b, "set_snippet_enabled", json!({"label": "wide", "on": false})).unwrap();
        assert_eq!(block_ready(b.vault().read_string(appearance::APPEARANCE_REL)).unwrap(), "{\n  \"cssTheme\": \"Ink\",\n  \"enabledCssSnippets\": [\n    \"red\"\n  ]\n}");
        assert!(call(&b, "set_snippet_enabled", json!({"label": "red"})).unwrap_err().contains("`on`"));
        // paste: a PNG lands in the attachment folder, the embed comes back, the index knows it
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRxyz";
        let tm = json!({"y": 2026, "mo": 12, "d": 19, "h": 8, "mi": 5, "s": 9, "ms": 0, "off": 0, "epoch_ms": 0});
        let data = opensidian_core::b64::b64_encode(png);
        w(".obsidian/app.json", r#"{"attachmentFolderPath":"./att"}"#);
        let p = call(&b, "paste_image", json!({"note": "sub/B", "mime": "image/png", "data": data, "tm": tm})).unwrap();
        assert_eq!(p, json!({"text": "![[Pasted image 20261219080509.png]]", "path": "sub/att/Pasted image 20261219080509.png"}));
        assert_eq!(block_ready(b.vault().read("sub/att/Pasted image 20261219080509.png")).unwrap(), png);
        assert!(call(&b, "list_images", json!({})).unwrap().as_array().unwrap().contains(&json!("sub/att/Pasted image 20261219080509.png")));
        let q = call(&b, "paste_image", json!({"note": "A", "mime": "image/png", "data": data, "tm": tm})).unwrap();
        assert_eq!(q["path"], json!("att/Pasted image 20261219080509.png"));
        assert_eq!(q["text"], json!("![[att/Pasted image 20261219080509.png]]"), "basename taken elsewhere: the full path");
        // refusals: desktop sentences, nothing written
        let bad = |note: &str, mime: &str, data: &str| call(&b, "paste_image", json!({"note": note, "mime": mime, "data": data, "tm": tm})).unwrap_err();
        assert_eq!(bad("A", "image/jpeg", &data), "image/jpeg: not an image type Opensidian pastes");
        assert_eq!(bad("A", "image/png", &opensidian_core::b64::b64_encode(b"<svg/>")), pasteimg::PasteErr::BadMagic.say());
        assert_eq!(bad("Nope", "image/png", &data), "open a note first");
        assert_eq!(bad("A", "image/png", "@@@"), "the clipboard image is not valid base64");
        w(".obsidian/app.json", r#"{"attachmentFolderPath":"../out"}"#);
        assert_eq!(bad("A", "image/png", &data), "the attachment folder is not inside the vault");
        assert!(call(&b, "paste_image", json!({"note": "A", "mime": "image/png", "data": data, "tm": {"y": 2026, "mo": 13, "d": 1, "h": 0, "mi": 0, "s": 0, "ms": 0, "off": 0, "epoch_ms": 0}})).unwrap_err().contains("invalid clock"));
        assert!(block_ready(b.vault().stat("out")).unwrap().is_none());
    }
}
