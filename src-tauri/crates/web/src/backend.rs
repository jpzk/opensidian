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

use opensidian_core::index::{Index, MAX_NOTE_BYTES};
use opensidian_core::vault::norm;
use opensidian_core::Vault;
use serde_json::{json, Value};

use opensidian_core::i18n;
use opensidian_core::render::{reading_block_lines, render_with_br};

use crate::embeds::WebEmbeds;
use crate::table;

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

pub struct Backend {
    vault: Box<dyn Vault>,
    /// what vault_get reports (the UI shows its last path segment as the vault name)
    label: String,
    index: RefCell<Index>,
}

pub fn unsupported(cmd: &str) -> String {
    format!("{}{cmd}", table::UNSUPPORTED_PREFIX)
}

fn arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| format!("missing string argument `{key}`"))
}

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
        Backend { vault, label: label.to_string(), index: RefCell::new(ix) }
    }

    /// Re-walk the vault (after an import replaced its files).
    pub async fn reindex(&self) {
        let ix = Index::build_from(&*self.vault).await;
        *self.index.borrow_mut() = ix;
    }

    pub fn vault(&self) -> &dyn Vault {
        &*self.vault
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
                self.vault.write(&p, content.as_bytes()).await.map_err(|e| e.to_string())?;
                self.index.borrow_mut().upsert(&n, content);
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
            _ => Err(format!("not implemented on web yet: {cmd}")),
        }
    }

    /// a boolean of .obsidian/app.json (absent / unreadable / not a bool -> false)
    async fn app_bool(&self, key: &str) -> bool {
        let Ok(s) = self.vault.read_string(".obsidian/app.json").await else { return false };
        serde_json::from_str::<Value>(&s).ok().and_then(|v| v.get(key).and_then(Value::as_bool)).unwrap_or(false)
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
}
