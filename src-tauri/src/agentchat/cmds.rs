// SPDX-License-Identifier: GPL-3.0-or-later
/*! agent-core: the tauri commands of Settings › Agent (design §4).

Every command derives the vault from the calling window (cur_vault -> mcp::cfg::Key: the id from
the canonical path, the folder identity), never from page arguments. Every per-vault write is
bound to THIS folder (Change::Bind first), like agent_set. The core plugin switch
(.obsidian/core-plugins.json "agent-chat", default OFF) gates every write: a vault that never
switched the plugin on cannot be configured from its page.

Native confirm (consent::Kind::AgentChat, default Cancel) before every change that widens what
the Agent may do or moves a secret: a tool-policy change, "own session files" on, an API key
stored or cleared, a keyed endpoint pointed at another base URL, a keyed endpoint removed. The
rest (names, models, the default model, the prompt, the sessions folder, revoking a grant) grants
nothing and is written directly. The keyring is touched off the async runtime's worker
(spawn_blocking): a keyring prompt can wait for the user.
*/
use super::{cfg, keys};
use crate::{cfgstore, consent, mcp, Vault};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const HEAD_POLICY: &str = "Change what the Agent may do in this vault?";
const HEAD_OWN: &str = "Let the Agent write its own session files?";
const HEAD_KEY: &str = "Store an API key for the Agent in the OS keyring?";
const HEAD_KEY_CLEAR: &str = "Remove an API key of the Agent from the OS keyring?";
const HEAD_REBASE: &str = "Send the Agent's API key to a new address?";
const HEAD_DEFMODE: &str = "Start new Agent chats in Auto edit?";

/// the lines of the default-mode confirm (what Auto edit means for every NEW chat of this vault)
pub(crate) fn default_mode_lines(from: &str) -> Vec<String> {
    let from = if from == "read" { "Read only" } else { "Ask first" };
    vec![
        format!("Default permission mode of new chats: {from} -> Auto edit"),
        "Every new chat may then edit and create notes without asking first.".into(),
        "Switched-off tools, the folder lists and the command allowlist still hold.".into(),
        "Existing chats keep their mode. Revoke here or per chat from the composer.".into(),
    ]
}

/// the vault's core plugin switch (only an explicit true is on)
pub(crate) fn plugin_on(root: &Path) -> bool {
    let core = crate::settings::vcfg_in(root, &crate::settings::VaultCfg { file: "core-plugins".into(), patch: None }).unwrap_or_default();
    cfg::plugin_on(&core)
}

pub(crate) fn require_on(root: &Path) -> Result<(), String> {
    if plugin_on(root) {
        Ok(())
    } else {
        Err("agent: the Agent core plugin is off for this vault (Settings › Core plugins)".into())
    }
}

/// the window's vault and its key
pub(crate) fn window_vault(v: &Vault) -> Result<(PathBuf, mcp::cfg::Key), String> {
    let p = crate::cur_vault(v).ok_or("no vault is open in this window")?;
    let key = mcp::cfg::Key::of(&p);
    Ok((p, key))
}

/// the stored state as this folder sees it
pub(crate) fn stored(key: &mcp::cfg::Key) -> cfg::Cfg {
    cfg::Cfg::from_cfg(&crate::cfg_value()).view(key)
}

async fn keyed() -> Vec<String> {
    tauri::async_runtime::spawn_blocking(|| keys::keyed(&keys::Os)).await.unwrap_or_default()
}

async fn report(key: &mcp::cfg::Key, root: &Path) -> Value {
    let keyed = keyed().await;
    let mut r = cfg::report(&stored(key), &key.id, &|id| keyed.iter().any(|k| k == id));
    r["enabled"] = json!(plugin_on(root));
    r["fileRecovery"] = json!(crate::recovery_switched_on(root));
    r
}

/// a fresh entry id: "<prefix>" + 8 hex digits from the OS RNG
fn new_id(prefix: &str) -> Result<String, String> {
    let mut b = [0u8; 4];
    crate::vaultfs::os_random(&mut b).map_err(|e| format!("agent: no OS randomness for an id: {e}"))?;
    Ok(format!("{prefix}{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>()))
}

/// write `changes`, per-vault ones bound to this folder first
pub(crate) fn write(key: &mcp::cfg::Key, changes: Vec<cfg::Change>) -> Result<(), String> {
    let per_vault = changes.iter().any(|c| {
        matches!(c, cfg::Change::Folder { .. } | cfg::Change::OwnFiles { .. } | cfg::Change::DefaultMode { .. } | cfg::Change::Policy { .. } | cfg::Change::GrantAdd { .. } | cfg::Change::GrantDel { .. })
    });
    let mut ops = Vec::new();
    if per_vault {
        let ident = key.folder.clone().ok_or("agent: this folder's filesystem gives no stable identity (no birth time), so the Agent cannot be set up for it")?;
        ops.push(cfgstore::Op::AgentChat(cfg::Change::Bind { vault: key.id.clone(), ident }));
    }
    ops.extend(changes.into_iter().map(cfgstore::Op::AgentChat));
    crate::cfg_try_update(&ops)
}

/// the native confirm (consent::Kind::AgentChat): Ok(true) only for Allow
pub(crate) async fn confirm(win: &tauri::Window, head: &'static str, root: &Path, lines: &[String]) -> Result<bool, String> {
    let slot = consent::admit()?;
    let q = consent::agentchat_question(head, &root.to_string_lossy(), lines);
    consent::ask(slot, win.clone(), consent::Kind::AgentChat, q).await
}

fn str_field<'a>(v: &'a Value, k: &str) -> Result<&'a str, String> {
    v[k].as_str().ok_or_else(|| format!("agent: {k} must be a string"))
}

/// one page request -> one Change (the vault from the window). Ids of NEW entries are made here.
pub(crate) fn change_from_page(v: &Value, vault: &str) -> Result<cfg::Change, String> {
    let vault = vault.to_string();
    if let Some(e) = v.get("endpoint") {
        let id = match e["id"].as_str() {
            Some(id) => id.to_string(),
            None => new_id("e")?,
        };
        return Ok(cfg::Change::EndpointPut(cfg::Endpoint { id, name: str_field(e, "name")?.into(), base: str_field(e, "base")?.into() }));
    }
    if let Some(id) = v["endpointDel"].as_str() {
        return Ok(cfg::Change::EndpointDel { id: id.into() });
    }
    if let Some(m) = v.get("model") {
        let id = match m["id"].as_str() {
            Some(id) => id.to_string(),
            None => new_id("m")?,
        };
        return Ok(cfg::Change::ModelPut(cfg::ModelEntry {
            id,
            endpoint: str_field(m, "endpoint")?.into(),
            model: str_field(m, "model")?.into(),
            name: str_field(m, "name")?.into(),
        }));
    }
    if let Some(id) = v["modelDel"].as_str() {
        return Ok(cfg::Change::ModelDel { id: id.into() });
    }
    if let Some(d) = v.get("defaultModel") {
        return Ok(cfg::Change::DefaultModel { id: d.as_str().map(str::to_string) });
    }
    if let Some(d) = v.get("commentModel") {
        // null = same as new chats; anything else that is no id is an error, not that choice
        return match d {
            Value::Null => Ok(cfg::Change::CommentModel { id: None }),
            Value::String(s) => Ok(cfg::Change::CommentModel { id: Some(s.clone()) }),
            _ => Err("agent: commentModel must be a string or null".into()),
        };
    }
    if let Some(p) = v.get("prompt") {
        let text = match &p["text"] {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            _ => return Err("agent: prompt.text must be a string or null".into()),
        };
        let note = p["note"].as_str().unwrap_or(cfg::DEFAULT_NOTE).to_string();
        return Ok(cfg::Change::Prompt(cfg::Prompt { note_mode: p["mode"].as_str() == Some("note"), text, note }));
    }
    if let Some(w) = v.get("webSearch") {
        let b = w.as_str().ok_or("agent: webSearch must be a string")?.trim();
        return Ok(cfg::Change::WebSearch { base: (!b.is_empty()).then(|| b.to_string()) });
    }
    if let Some(f) = v["folder"].as_str() {
        return Ok(cfg::Change::Folder { vault, folder: f.into() });
    }
    if let Some(on) = v["ownFiles"].as_bool() {
        return Ok(cfg::Change::OwnFiles { vault, on });
    }
    if let Some(m) = v["defaultMode"].as_str() {
        return Ok(cfg::Change::DefaultMode { vault, mode: m.into() });
    }
    if let Some(g) = v["grantDel"].as_str() {
        return Ok(cfg::Change::GrantDel { vault, grant: g.into() });
    }
    Err("agent: unknown settings change".into())
}

/* Settings › Agent: the stored state for this window's vault (endpoints with keySet only,
   models, the prompt, the sessions folder, the Agent's own tool policy, the chat grants).
   gate: vault-confined read — the vault is the window's own (Rust); no key value is read
   (keySet comes from the keyring's id list) and none is ever returned. */
#[tauri::command]
pub(crate) async fn agentchat_cfg_get(v: tauri::State<'_, Vault>) -> Result<Value, String> {
    let (p, key) = window_vault(&v)?;
    Ok(report(&key, &p).await)
}

/* Settings › Agent: one change of the app-side Agent settings.
   gate: core plugin on for this vault (Rust reads core-plugins.json) + consent — the native
   confirm (Kind::AgentChat, default Cancel) before a keyed endpoint is pointed at another base
   URL, a keyed endpoint is removed (its key leaves the keyring), "own session files" goes on or
   the default mode of new chats is raised to Auto edit.
   Every value is validated in cfg::validate and re-validated by cfgstore's writer. */
#[tauri::command]
pub(crate) async fn agentchat_cfg_set(win: tauri::Window, v: tauri::State<'_, Vault>, change: Value) -> Result<Value, String> {
    let (p, key) = window_vault(&v)?;
    require_on(&p)?;
    let c = cfg::validate(change_from_page(&change, &key.id)?)?;
    let st = stored(&key);
    fn has_key(id: &str, keyed: &[String]) -> bool {
        keyed.iter().any(|k| k == id)
    }
    match &c {
        cfg::Change::EndpointPut(e) => {
            if let Some(lines) = cfg::rebase_lines(&st, e, has_key(&e.id, &keyed().await)) {
                if !confirm(&win, HEAD_REBASE, &p, &lines).await? {
                    eprintln!("[agentchat] endpoint {}: cancelled in the confirm, nothing written", e.id);
                    return Ok(report(&key, &p).await);
                }
            }
        }
        cfg::Change::EndpointDel { id } => {
            if has_key(id, &keyed().await) {
                let name = st.endpoint(id).map(|e| e.name.clone()).unwrap_or_default();
                let lines = vec![format!("Endpoint {name:?}: removed, and its API key deleted from the OS keyring")];
                if !confirm(&win, HEAD_KEY_CLEAR, &p, &lines).await? {
                    return Ok(report(&key, &p).await);
                }
                let id = id.clone();
                tauri::async_runtime::spawn_blocking(move || keys::clear(&keys::Os, &id)).await.map_err(|e| e.to_string())??;
            }
        }
        cfg::Change::OwnFiles { on: true, .. } if !st.vault(&key.id).own_files => {
            let lines = vec![
                format!("Sessions folder {:?}: the Agent's tools may write in it: no -> yes", st.vault(&key.id).folder),
                "The Agent could then change the record of its own sessions.".into(),
            ];
            if !confirm(&win, HEAD_OWN, &p, &lines).await? {
                return Ok(report(&key, &p).await);
            }
        }
        // agent-ux (Settings › Agent › New chats): a default of Auto edit lets every NEW chat edit
        // notes without a card, so raising it to "edit" asks natively first; lowering it does not
        cfg::Change::DefaultMode { mode, .. } if mode == "edit" && st.vault(&key.id).default_mode != "edit" => {
            if !confirm(&win, HEAD_DEFMODE, &p, &default_mode_lines(&st.vault(&key.id).default_mode)).await? {
                eprintln!("[agentchat] default mode {}: cancelled in the confirm, nothing written", key.id);
                return Ok(report(&key, &p).await);
            }
        }
        _ => {}
    }
    eprintln!("[agentchat] set {c:?}");
    write(&key, vec![c])?;
    Ok(report(&key, &p).await)
}

/* Settings › Agent › Tools / permissions: one change of the Agent's OWN tool policy (MCP's
   rows: mode, Read all / Write all, tools, commands, folders), or several at once
   ({"batch": [...]}), in MCP's page format (mcp::cfg::changes_from_page).
   gate: core plugin on + consent — EVERY change (up and down, as MCP) is written only after the
   native confirm showing before -> after (cfg::policy_lines over mcp::cfg::describe). */
#[tauri::command]
pub(crate) async fn agentchat_policy_set(win: tauri::Window, v: tauri::State<'_, Vault>, change: Value) -> Result<Value, String> {
    let (p, key) = window_vault(&v)?;
    require_on(&p)?;
    let changes = mcp::cfg::changes_from_page(&change, &key.id)?;
    if let Some(c) = changes.iter().find(|c| !cfg::policy_change_ok(c)) {
        return Err(format!("agent: {c:?} is not an Agent setting"));
    }
    let Some((changes, lines)) = cfg::policy_lines(&stored(&key), &key.id, &changes)? else {
        return Ok(report(&key, &p).await);
    };
    if !confirm(&win, HEAD_POLICY, &p, &lines).await? {
        eprintln!("[agentchat] policy: cancelled in the confirm, nothing written");
        return Ok(report(&key, &p).await);
    }
    eprintln!("[agentchat] policy {changes:?}");
    write(&key, changes.into_iter().map(|change| cfg::Change::Policy { vault: key.id.clone(), change }).collect())?;
    Ok(report(&key, &p).await)
}

/* Settings › Agent › Endpoints › Set / Replace key. The key goes from this argument straight to
   the OS keyring (keys::set); it is never logged, never written to a file, never returned.
   gate: core plugin on + consent — the native confirm names the endpoint and its base URL
   (the key will be sent there). */
#[tauri::command]
pub(crate) async fn agentchat_key_set(win: tauri::Window, v: tauri::State<'_, Vault>, endpoint: String, key: String) -> Result<Value, String> {
    let (p, vk) = window_vault(&v)?;
    require_on(&p)?;
    let e = stored(&vk).endpoint(&endpoint).cloned().ok_or("agent: no such endpoint")?;
    keys::check(&key)?;
    let lines = vec![
        format!("Endpoint {:?}: API key {}", e.name, if keyed().await.contains(&e.id) { "replaced" } else { "stored" }),
        format!("The key will be sent to {:?} with every request of the Agent through this endpoint.", e.base),
    ];
    if !confirm(&win, HEAD_KEY, &p, &lines).await? {
        return Ok(report(&vk, &p).await);
    }
    tauri::async_runtime::spawn_blocking(move || keys::set(&keys::Os, &e.id, &key)).await.map_err(|e| e.to_string())??;
    eprintln!("[agentchat] key stored for endpoint {endpoint}");
    Ok(report(&vk, &p).await)
}

/* Settings › Agent › Endpoints › Clear key.
   gate: core plugin on + consent (native confirm naming the endpoint). */
#[tauri::command]
pub(crate) async fn agentchat_key_clear(win: tauri::Window, v: tauri::State<'_, Vault>, endpoint: String) -> Result<Value, String> {
    let (p, vk) = window_vault(&v)?;
    require_on(&p)?;
    let e = stored(&vk).endpoint(&endpoint).cloned().ok_or("agent: no such endpoint")?;
    let lines = vec![format!("Endpoint {:?}: API key deleted from the OS keyring", e.name)];
    if !confirm(&win, HEAD_KEY_CLEAR, &p, &lines).await? {
        return Ok(report(&vk, &p).await);
    }
    tauri::async_runtime::spawn_blocking(move || keys::clear(&keys::Os, &e.id)).await.map_err(|e| e.to_string())??;
    eprintln!("[agentchat] key cleared for endpoint {endpoint}");
    Ok(report(&vk, &p).await)
}

/// GET {base}/models through `t` (the key, if any, as Bearer): the sorted, unique model ids
pub(crate) fn fetch_models(t: &dyn super::net::Transport, base: &str, key: Option<&keys::Key>) -> Result<Vec<String>, String> {
    let mut body = Vec::new();
    let cancel = super::net::Cancel::new();
    let req = super::net::Req { url: format!("{}/models", base.trim_end_matches('/')), key, body: None, io_timeout_s: super::net::IO_TIMEOUT_S };
    let mut sink = |c: &[u8]| -> Result<(), String> {
        if body.len() + c.len() > 4 * 1024 * 1024 {
            return Err("Agent: /models answer too large".into());
        }
        body.extend_from_slice(c);
        Ok(())
    };
    t.send(&req, &cancel, &mut sink).map_err(|e| super::net::redact(&e.text(), key))?;
    super::llm::parse_models(&body)
}

/* Settings › Agent › Models › Fetch /models: the model ids an endpoint offers (a helper for
   typing the id; nothing is written). The base URL and key come from the stored endpoint (Rust),
   never from the page; the key goes only to that base (net.rs rules: no redirect, redacted errors).
   gate: core plugin on for this vault; the endpoint must be configured (cfg::norm_base checked). */
#[tauri::command]
pub(crate) async fn agentchat_models_fetch(v: tauri::State<'_, Vault>, endpoint: String) -> Result<Vec<String>, String> {
    let (p, vk) = window_vault(&v)?;
    require_on(&p)?;
    let e = stored(&vk).endpoint(&endpoint).cloned().ok_or("agent: no such endpoint")?;
    tauri::async_runtime::spawn_blocking(move || {
        let key = keys::get(&keys::Os, &e.id)?;
        fetch_models(&super::net::Os, &e.base, key.as_ref())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_requests_map_to_changes_with_the_windows_vault() {
        let c = change_from_page(&json!({"endpoint": {"name": "Local", "base": "http://127.0.0.1:9/v1"}}), "v1").unwrap();
        match c {
            cfg::Change::EndpointPut(e) => assert!(e.id.starts_with('e') && e.id.len() == 9, "{e:?}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(change_from_page(&json!({"folder": "chats", "vault": "other"}), "v1").unwrap(), cfg::Change::Folder { vault: "v1".into(), folder: "chats".into() });
        assert_eq!(change_from_page(&json!({"defaultModel": null}), "v1").unwrap(), cfg::Change::DefaultModel { id: None });
        assert_eq!(change_from_page(&json!({"commentModel": null}), "v1").unwrap(), cfg::Change::CommentModel { id: None });
        assert_eq!(change_from_page(&json!({"commentModel": "m1"}), "v1").unwrap(), cfg::Change::CommentModel { id: Some("m1".into()) });
        assert!(change_from_page(&json!({"commentModel": 1}), "v1").is_err());
        assert_eq!(change_from_page(&json!({"defaultMode": "edit", "vault": "other"}), "v1").unwrap(), cfg::Change::DefaultMode { vault: "v1".into(), mode: "edit".into() });
        assert!(cfg::validate(change_from_page(&json!({"defaultMode": "god"}), "v1").unwrap()).is_err(), "a mode outside ask/read/edit");
        assert_eq!(change_from_page(&json!({"webSearch": " https://s.example "}), "v1").unwrap(), cfg::Change::WebSearch { base: Some("https://s.example".into()) });
        assert_eq!(change_from_page(&json!({"webSearch": "  "}), "v1").unwrap(), cfg::Change::WebSearch { base: None }, "empty = off");
        assert!(change_from_page(&json!({"webSearch": true}), "v1").is_err());
        assert!(change_from_page(&json!({"grantAdd": "mode:edit"}), "v1").is_err(), "a grant is never added from a page");
        assert!(change_from_page(&json!({"bind": "1:2"}), "v1").is_err());
        assert!(change_from_page(&json!({"prompt": {"text": 5}}), "v1").is_err());
    }

    /// AGENTS.md: every command states its gate; the Settings commands are registered
    #[test]
    fn every_command_states_its_gate_and_is_registered() {
        let all = include_str!("cmds.rs");
        let src = &all[..all.find("#[cfg(test)]").unwrap()];
        let main = include_str!("../main.rs");
        let reg = &main[main.find("generate_handler![").unwrap()..];
        let mut n = 0;
        for (i, _) in src.match_indices("#[tauri::command]") {
            let before = &src[..i];
            let comment = &before[before.rfind("/*").expect("a comment before the command")..];
            assert!(comment.contains("gate:"), "no gate stated before {}", &src[i..i + 80]);
            let name = src[i..].split("fn ").nth(1).unwrap().split('(').next().unwrap();
            assert!(reg.contains(&format!("agentchat::cmds::{name}")), "{name} is not registered");
            n += 1;
        }
        assert_eq!(n, 6);
    }

    /// agent-ux settings steer: raising the default mode of new chats to Auto edit goes through the
    /// native confirm BEFORE the write (and Cancel writes nothing); the confirm names what it means
    #[test]
    fn raising_the_default_mode_to_auto_edit_asks_natively_before_the_write() {
        let all = include_str!("cmds.rs");
        let src = &all[..all.find("#[cfg(test)]").unwrap()];
        let set = &src[src.find("fn agentchat_cfg_set(").unwrap()..];
        let set = &set[..set.find("\n}\n").unwrap()];
        let arm = &set[set.find("cfg::Change::DefaultMode { mode, .. } if mode == \"edit\"").expect("the DefaultMode consent arm")..];
        let ask = arm.find("confirm(&win, HEAD_DEFMODE").expect("the native confirm");
        let cancel = arm.find("return Ok(report(").expect("Cancel returns before the write");
        assert!(ask < cancel && cancel < arm.find("write(&key, vec![c])").expect("the write after the match"));
        let l = default_mode_lines("ask").join("\n");
        assert!(l.contains("Ask first -> Auto edit") && l.contains("without asking") && l.contains("Revoke"), "{l}");
        assert!(default_mode_lines("read")[0].contains("Read only -> Auto edit"));
    }

    #[test]
    fn fetch_models_gets_base_slash_models_with_the_key_and_parses_ids() {
        use super::super::net::fake::{Answer, Fake};
        let f = Fake::new(vec![Answer::Ok(vec![br#"{"data":[{"id":"b"},{"id":"a"}]}"#.to_vec()]), Answer::Status(401, None, "bad key sk-test-123")]);
        let k = keys::Key::for_test("sk-test-123");
        assert_eq!(fetch_models(&f, "http://127.0.0.1:9/v1/", Some(&k)).unwrap(), vec!["a", "b"]);
        let seen = f.seen.lock().unwrap()[0].clone();
        assert_eq!(seen.0, "http://127.0.0.1:9/v1/models");
        assert_eq!(seen.1.as_deref(), Some("Bearer sk-test-123"));
        assert!(seen.2.is_none(), "a GET");
        let e = fetch_models(&f, "http://127.0.0.1:9/v1", Some(&k)).unwrap_err();
        assert!(e.contains("401") && !e.contains("sk-test-123"), "{e}");
    }

    #[test]
    fn grants_and_bindings_never_come_from_a_page_and_writes_need_the_plugin() {
        let src = include_str!("cmds.rs");
        let body = &src[..src.find("#[cfg(test)]").unwrap()];
        assert!(!body.contains("GrantAdd { vault"), "a grant is added only by perm.rs after the native confirm");
        for f in ["agentchat_cfg_set", "agentchat_policy_set", "agentchat_key_set", "agentchat_key_clear", "agentchat_models_fetch"] {
            let at = body.find(&format!("fn {f}(")).unwrap();
            let head = &body[at..at + 400];
            assert!(head.contains("require_on(&p)?;"), "{f} must check the core plugin switch first");
        }
    }
}
