// SPDX-License-Identifier: GPL-3.0-or-later
/* Agent access (MCP) settings — the ONE reader and writer of the "agentAccess" key of
   ~/.opensidian.json (design/mcp-design.md §3 "Where state lives").

   - Stored in the app config through cfgstore, NEVER in a vault's .obsidian/: a synced,
     shared or downloaded vault must not be able to switch agent access on or raise its
     mode. Nothing under a vault is read here.
   - Shape: {"enabled": bool, "vaults": {"<vault id>": {"mode": "read"|"suggest"|"edit",
     "toolsOff": [name...], "commands": [id...], "include": [folder...],
     "exclude": [folder...]}}}. The vault id is filehist::vault_id (sha256 of the canonical
     vault path, derived in Rust), so a page can never name another vault.
   - Written only by cfgstore Op::Agent(Change) after `validate`; a generic write naming
     the key (Set / SetIn / MergeIn / InsertIn) is refused in cfgstore::apply, like the
     Security key and the spawn grants.
   - Enabling access and raising a vault's mode LOWER a protection: `needs_consent` says
     so, and `decide` lets such a change through only with the native dialog's answer.
     Disabling and lowering are written at once, no dialog.
   - Missing or malformed = the default: off, Suggest, every tool on, no commands, no
     folder filter. */
use crate::consent;
use opensidian_mcp_core::paths::VaultPath;
use opensidian_mcp_core::policy::{tool_spec, Mode, Policy};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub const KEY: &str = "agentAccess";

/// most entries in one list (commands, include, exclude, toolsOff)
pub const LIST_MAX: usize = 64;

/* command_run: a command id can be put on the allowlist only if it is here. Each one
   was reviewed (§12.6): it only moves the view or toggles a pane, never writes, starts a
   program, opens a link, or touches plugins, settings or secrets. */
pub const SAFE_COMMANDS: &[&str] = &[
    "app:toggle-left-sidebar",
    "app:toggle-right-sidebar",
    "graph:open",
    "graph:open-local",
    "editor:toggle-source",
    "markdown:toggle-preview",
];

/// one vault's stored policy (the user-facing subset of mcp-core's Policy)
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultAccess {
    pub mode: String,
    pub tools_off: Vec<String>,
    pub commands: Vec<String>,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

/// the whole stored state
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Access {
    pub enabled: bool,
    pub vaults: std::collections::BTreeMap<String, VaultAccess>,
}

/// One change, as the Settings page asks for it. The vault is filled in by Rust
/// (the window's own vault id), never taken from the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Change {
    Enabled(bool),
    Mode { vault: String, mode: String },
    Tool { vault: String, tool: String, on: bool },
    Commands { vault: String, ids: Vec<String> },
    Folders { vault: String, include: Vec<String>, exclude: Vec<String> },
}

fn str_list(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).take(LIST_MAX).collect())
        .unwrap_or_default()
}

fn vault_of(v: &Value) -> VaultAccess {
    let mode = v["mode"].as_str().and_then(Mode::parse).unwrap_or_default();
    VaultAccess {
        mode: mode.as_str().to_string(),
        tools_off: str_list(&v["toolsOff"]).into_iter().filter(|t| tool_spec(t).is_some()).collect(),
        commands: str_list(&v["commands"]).into_iter().filter(|c| SAFE_COMMANDS.contains(&c.as_str())).collect(),
        include: str_list(&v["include"]).into_iter().filter(|p| VaultPath::parse(p).is_ok()).collect(),
        exclude: str_list(&v["exclude"]).into_iter().filter(|p| VaultPath::parse(p).is_ok()).collect(),
    }
}

impl Access {
    pub fn from_cfg(cfg: &Value) -> Access {
        let a = &cfg[KEY];
        let vaults = a["vaults"]
            .as_object()
            .map(|o| o.iter().map(|(k, v)| (k.clone(), vault_of(v))).collect())
            .unwrap_or_default();
        Access { enabled: a["enabled"].as_bool() == Some(true), vaults }
    }

    /// the stored policy of `vault` (defaults when none is stored)
    pub fn vault(&self, vault: &str) -> VaultAccess {
        self.vaults.get(vault).cloned().unwrap_or_else(|| vault_of(&Value::Null))
    }

    pub fn mode(&self, vault: &str) -> Mode {
        Mode::parse(&self.vault(vault).mode).unwrap_or_default()
    }

    /// mcp-core's Policy for `vault`: what tools/list and every call are checked against
    pub fn policy(&self, vault: &str) -> Policy {
        let va = self.vault(vault);
        let mut p = Policy::with_mode(self.mode(vault));
        p.disabled_tools = va.tools_off.iter().cloned().collect();
        p.command_allowlist = va.commands.iter().cloned().collect();
        p.include = va.include.iter().filter_map(|s| VaultPath::parse(s).ok()).collect();
        p.exclude = va.exclude.iter().filter_map(|s| VaultPath::parse(s).ok()).collect();
        p
    }
}

fn valid_vault(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(format!("agent access: bad vault id {id:?}"));
    }
    Ok(())
}

fn folders(list: &[String], what: &str) -> Result<Vec<String>, String> {
    if list.len() > LIST_MAX {
        return Err(format!("agent access: more than {LIST_MAX} {what} folders"));
    }
    let mut out = Vec::new();
    for s in list {
        let p = VaultPath::parse(s.trim_end_matches('/')).map_err(|e| format!("agent access: {what} folder {s:?}: {e}"))?;
        if p.is_root() {
            return Err(format!("agent access: {what} folder may not be the vault root"));
        }
        let s = p.as_string();
        if !out.contains(&s) {
            out.push(s);
        }
    }
    Ok(out)
}

/// a change the page asked for, checked and normalised; Err = refused, nothing written
pub fn validate(c: Change) -> Result<Change, String> {
    Ok(match c {
        Change::Enabled(on) => Change::Enabled(on),
        Change::Mode { vault, mode } => {
            valid_vault(&vault)?;
            let m = Mode::parse(&mode).ok_or_else(|| format!("agent access: unknown mode {mode:?}"))?;
            Change::Mode { vault, mode: m.as_str().into() }
        }
        Change::Tool { vault, tool, on } => {
            valid_vault(&vault)?;
            let t = tool_spec(&tool).ok_or_else(|| format!("agent access: unknown tool {tool:?}"))?;
            Change::Tool { vault, tool: t.name.into(), on }
        }
        Change::Commands { vault, ids } => {
            valid_vault(&vault)?;
            if ids.len() > LIST_MAX {
                return Err(format!("agent access: more than {LIST_MAX} commands"));
            }
            let mut out: Vec<String> = Vec::new();
            for id in ids {
                if !SAFE_COMMANDS.contains(&id.as_str()) {
                    return Err(format!("agent access: command {id:?} has not been reviewed for agents"));
                }
                if !out.contains(&id) {
                    out.push(id);
                }
            }
            Change::Commands { vault, ids: out }
        }
        Change::Folders { vault, include, exclude } => {
            valid_vault(&vault)?;
            Change::Folders { vault, include: folders(&include, "include")?, exclude: folders(&exclude, "exclude")? }
        }
    })
}

/// true when `c` lowers a protection: switching access on, or raising a vault's mode
/// (Read < Suggest < Edit). Such a change is written only after the native consent.
pub fn needs_consent(stored: &Access, c: &Change) -> bool {
    match c {
        Change::Enabled(on) => *on && !stored.enabled,
        Change::Mode { vault, mode } => Mode::parse(mode).is_some_and(|m| m > stored.mode(vault)),
        _ => false,
    }
}

/// the change to write, or None: a change that needs consent goes through only when
/// `confirmed` is the native dialog's Allow
pub fn decide(stored: &Access, c: Change, confirmed: bool) -> Option<Change> {
    if needs_consent(stored, &c) && !confirmed {
        return None;
    }
    Some(c)
}

/// the native question a change needs before it is written (None = it lowers nothing and
/// is written at once). `vault_path` = the window's vault path as Rust holds it.
pub fn question(stored: &Access, c: &Change, vault_path: &str, vault_id: &str) -> Option<(consent::Kind, consent::Question)> {
    if !needs_consent(stored, c) {
        return None;
    }
    Some(match c {
        Change::Mode { vault, mode } => {
            (consent::Kind::Agent, consent::agent_mode_question(vault_path, stored.mode(vault).as_str(), mode))
        }
        _ => (consent::Kind::Agent, consent::agent_enable_question(vault_path, stored.mode(vault_id).as_str())),
    })
}

/// THE gate of agent_set: validate, then — when the change lowers a protection — ask the
/// native question through `ask` (production: consent::ask_sync; nothing else answers it) and
/// let the change through only on its Allow. Some(change) = write it; None = nothing written.
pub fn set_with(
    stored: &Access,
    c: Change,
    vault_path: &str,
    vault_id: &str,
    ask: impl FnOnce(consent::Kind, consent::Question) -> bool,
) -> Result<Option<Change>, String> {
    let c = validate(c)?;
    let confirmed = match question(stored, &c, vault_path, vault_id) {
        Some((k, q)) => ask(k, q),
        None => false,
    };
    Ok(decide(stored, c, confirmed))
}

/// the page's request, with the vault filled in by Rust: {"enabled":b} | {"mode":m} |
/// {"tool":t,"on":b} | {"commands":[..]} | {"include":[..],"exclude":[..]}
pub fn change_from_page(v: &Value, vault_id: &str) -> Result<Change, String> {
    let vault = vault_id.to_string();
    let list = |k: &str| -> Result<Vec<String>, String> {
        match &v[k] {
            Value::Null => Ok(Vec::new()),
            Value::Array(a) if a.len() <= LIST_MAX => {
                a.iter().map(|x| x.as_str().map(str::to_string).ok_or_else(|| format!("agent access: {k} must be strings"))).collect()
            }
            _ => Err(format!("agent access: {k} must be a list of at most {LIST_MAX}")),
        }
    };
    if let Some(on) = v["enabled"].as_bool() {
        return Ok(Change::Enabled(on));
    }
    if let Some(m) = v["mode"].as_str() {
        return Ok(Change::Mode { vault, mode: m.into() });
    }
    if let (Some(t), Some(on)) = (v["tool"].as_str(), v["on"].as_bool()) {
        return Ok(Change::Tool { vault, tool: t.into(), on });
    }
    if v.get("commands").is_some() {
        return Ok(Change::Commands { vault, ids: list("commands")? });
    }
    if v.get("include").is_some() || v.get("exclude").is_some() {
        return Ok(Change::Folders { vault, include: list("include")?, exclude: list("exclude")? });
    }
    Err("agent access: unknown change".into())
}

fn need_str(n: opensidian_mcp_core::policy::Need) -> &'static str {
    use opensidian_mcp_core::policy::Need;
    match n {
        Need::Mode(m) => m.as_str(),
        Need::Allowlist => "allowlist",
        Need::Always => "always",
    }
}

/// what the Settings page shows for one vault
pub fn report(a: &Access, vault_id: &str) -> Value {
    let va = a.vault(vault_id);
    json!({
        "enabled": a.enabled,
        "vault": vault_id,
        // the mode in force (a missing or unknown stored value reads as the default, Suggest)
        "mode": a.mode(vault_id).as_str(),
        "toolsOff": va.tools_off,
        "commands": va.commands,
        "include": va.include,
        "exclude": va.exclude,
        "safeCommands": SAFE_COMMANDS,
        "tools": opensidian_mcp_core::policy::TOOLS.iter().map(|t| json!({"name": t.name, "need": need_str(t.need)})).collect::<Vec<_>>(),
    })
}

/// the record of one vault inside the key's object (created when absent or not an object)
fn vault_rec<'a>(a: &'a mut Value, id: &str) -> &'a mut Value {
    if !a["vaults"].is_object() {
        a["vaults"] = json!({});
    }
    let r = &mut a["vaults"][id];
    if !r.is_object() {
        *r = json!({});
    }
    r
}

/// cfgstore::apply's arm for Op::Agent: re-validated here, so even a forged Op cannot
/// write anything but a valid field under the key
pub fn apply(v: &mut Value, c: &Change) {
    let c = match validate(c.clone()) {
        Ok(c) => c,
        Err(e) => return eprintln!("[cfg] refused: {e}"),
    };
    if !v[KEY].is_object() {
        v[KEY] = json!({});
    }
    let a = &mut v[KEY];
    match c {
        Change::Enabled(on) => a["enabled"] = json!(on),
        Change::Mode { vault, mode } => {
            let r = vault_rec(a, &vault);
            r["mode"] = json!(mode);
        }
        Change::Tool { vault, tool, on } => {
            let r = vault_rec(a, &vault);
            let mut off: BTreeSet<String> = str_list(&r["toolsOff"]).into_iter().collect();
            if on {
                off.remove(&tool);
            } else {
                off.insert(tool);
            }
            r["toolsOff"] = json!(off.into_iter().collect::<Vec<_>>());
        }
        Change::Commands { vault, ids } => {
            let r = vault_rec(a, &vault);
            r["commands"] = json!(ids);
        }
        Change::Folders { vault, include, exclude } => {
            let r = vault_rec(a, &vault);
            r["include"] = json!(include);
            r["exclude"] = json!(exclude);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cfgstore::{read_value_in, update_in, Op};
    use std::fs;
    use std::path::{Path, PathBuf};

    const V: &str = "0123456789abcdef0123456789abcdef";

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("agentcfg-{tag}-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// every file under `root` with its bytes (sorted), to prove a tree untouched
    fn tree(root: &Path) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    out.push((p.strip_prefix(root).unwrap().display().to_string() + "/", Vec::new()));
                    stack.push(p);
                } else {
                    out.push((p.strip_prefix(root).unwrap().display().to_string(), fs::read(&p).unwrap()));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn agent_access_defaults_off_suggest_twenty_tools() {
        let a = Access::from_cfg(&json!({}));
        assert!(!a.enabled);
        assert_eq!(a.mode(V), Mode::Suggest);
        let p = a.policy(V);
        assert!(p.command_allowlist.is_empty() && p.include.is_empty() && p.exclude.is_empty());
        assert_eq!(p.allowed_tools().len(), 20, "Suggest mode lists 20 tools");
        // the Settings page reads the mode in force, never an empty stored value
        assert_eq!(report(&a, V)["mode"], "suggest");
        assert_eq!(report(&a, V)["tools"].as_array().map(Vec::len), Some(opensidian_mcp_core::policy::TOOLS.len()));
        // malformed values read as the defaults
        let a = Access::from_cfg(&json!({KEY: {"enabled": "yes", "vaults": {V: {"mode": "root", "commands": ["rm"], "toolsOff": ["nope"]}}}}));
        assert!(!a.enabled);
        assert_eq!(a.vault(V), Access::default().vault(V));
    }

    #[test]
    fn agent_access_state_written_to_cfgstore_not_to_obsidian() {
        let d = tmp("cfgonly");
        let (cfg, locks, vault) = (d.join(".opensidian.json"), d.join("locks"), d.join("vault"));
        fs::create_dir_all(vault.join(".obsidian")).unwrap();
        fs::write(vault.join(".obsidian/app.json"), "{\"x\":1}").unwrap();
        fs::write(vault.join("a.md"), "# a\n").unwrap();
        let before = tree(&vault);
        let ops = [
            Op::Agent(Change::Enabled(true)),
            Op::Agent(Change::Mode { vault: V.into(), mode: "edit".into() }),
            Op::Agent(Change::Tool { vault: V.into(), tool: "ui_show".into(), on: false }),
            Op::Agent(Change::Commands { vault: V.into(), ids: vec!["graph:open".into()] }),
            Op::Agent(Change::Folders { vault: V.into(), include: vec!["Projects".into()], exclude: vec!["Projects/private/".into()] }),
        ];
        update_in(&locks, &cfg, &ops).unwrap();
        let v = read_value_in(&locks, &cfg);
        let a = Access::from_cfg(&v);
        assert!(a.enabled);
        assert_eq!(a.mode(V), Mode::Edit);
        let va = a.vault(V);
        assert_eq!(va.tools_off, vec!["ui_show"]);
        assert_eq!(va.commands, vec!["graph:open"]);
        assert_eq!((va.include, va.exclude), (vec!["Projects".to_string()], vec!["Projects/private".to_string()]));
        assert_eq!(tree(&vault), before, "the vault (and its .obsidian/) is untouched");
        assert!(tree(&vault).iter().all(|(_, b)| !String::from_utf8_lossy(b).contains(KEY)));
        // turning a tool back on removes it from the off list
        update_in(&locks, &cfg, &[Op::Agent(Change::Tool { vault: V.into(), tool: "ui_show".into(), on: true })]).unwrap();
        assert!(Access::from_cfg(&read_value_in(&locks, &cfg)).vault(V).tools_off.is_empty());
    }

    #[test]
    fn agent_access_generic_writes_of_the_key_are_refused() {
        let mut v = json!({});
        crate::cfgstore::apply(
            &mut v,
            &[
                Op::Set(KEY.into(), json!({"enabled": true})),
                Op::SetIn(KEY.into(), "enabled".into(), json!(true)),
                Op::MergeIn(KEY.into(), "vaults".into(), json!({V: {"mode": "edit"}})),
                Op::InsertIn(KEY.into(), "enabled".into(), json!(true)),
            ],
        );
        assert!(!Access::from_cfg(&v).enabled);
        assert_eq!(Access::from_cfg(&v).mode(V), Mode::Suggest);
        // a forged Op with an invalid field is re-validated in apply
        crate::cfgstore::apply(&mut v, &[Op::Agent(Change::Mode { vault: V.into(), mode: "root".into() })]);
        crate::cfgstore::apply(&mut v, &[Op::Agent(Change::Commands { vault: V.into(), ids: vec!["app:delete-file".into()] })]);
        crate::cfgstore::apply(&mut v, &[Op::Agent(Change::Folders { vault: V.into(), include: vec![".obsidian".into()], exclude: vec![] })]);
        assert_eq!(Access::from_cfg(&v).vault(V), Access::default().vault(V));
    }

    #[test]
    fn agent_access_enable_and_mode_raise_need_the_consent_answer() {
        let off = Access::default();
        let on = Access { enabled: true, ..Access::default() };
        // enabling: needs consent; without the Allow answer nothing is written
        assert!(needs_consent(&off, &Change::Enabled(true)));
        assert_eq!(decide(&off, Change::Enabled(true), false), None);
        assert_eq!(decide(&off, Change::Enabled(true), true), Some(Change::Enabled(true)));
        // disabling is instant
        assert!(!needs_consent(&on, &Change::Enabled(false)));
        assert_eq!(decide(&on, Change::Enabled(false), false), Some(Change::Enabled(false)));
        // raising the mode (Suggest default -> Edit, Read -> Suggest) needs consent
        let raise = Change::Mode { vault: V.into(), mode: "edit".into() };
        assert!(needs_consent(&on, &raise));
        assert_eq!(decide(&on, raise.clone(), false), None);
        assert_eq!(decide(&on, raise.clone(), true), Some(raise));
        let mut read = on.clone();
        read.vaults.insert(V.into(), VaultAccess { mode: "read".into(), ..Default::default() });
        assert!(needs_consent(&read, &Change::Mode { vault: V.into(), mode: "suggest".into() }));
        // lowering and same-mode are instant
        assert!(!needs_consent(&on, &Change::Mode { vault: V.into(), mode: "read".into() }));
        assert!(!needs_consent(&on, &Change::Mode { vault: V.into(), mode: "suggest".into() }));
        assert!(!needs_consent(&on, &Change::Tool { vault: V.into(), tool: "note_read".into(), on: true }));
    }

    #[test]
    fn agent_access_validate_refuses_bad_input() {
        assert!(validate(Change::Mode { vault: "../x".into(), mode: "read".into() }).is_err());
        assert!(validate(Change::Mode { vault: V.into(), mode: "admin".into() }).is_err());
        assert!(validate(Change::Tool { vault: V.into(), tool: "shell".into(), on: true }).is_err());
        assert!(validate(Change::Commands { vault: V.into(), ids: vec!["app:open-settings".into()] }).is_err());
        for bad in [".obsidian", ".Obsidian/plugins", "../out", "/etc", ""] {
            assert!(validate(Change::Folders { vault: V.into(), include: vec![bad.into()], exclude: vec![] }).is_err(), "{bad}");
        }
        assert_eq!(
            validate(Change::Commands { vault: V.into(), ids: vec!["graph:open".into(), "graph:open".into()] }),
            Ok(Change::Commands { vault: V.into(), ids: vec!["graph:open".into()] })
        );
    }
}
