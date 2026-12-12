// SPDX-License-Identifier: GPL-3.0-or-later
/* Agent access (MCP) settings — the ONE reader and writer of the "agentAccess" key of
   ~/.opensidian.json (design/mcp-design.md §3 "Where state lives").

   - Stored in the app config through cfgstore, NEVER in a vault's .obsidian/: a synced,
     shared or downloaded vault must not be able to switch agent access on or raise its
     mode. Nothing under a vault is read here.
   - Shape: {"enabled": bool, "vaults": {"<vault id>": {"folder": "<ino>:<birth ns>",
     "served": bool, "mode": "read"|"suggest"|"edit", "toolsOff": [name...],
     "commands": [id...], "include": [folder...], "exclude": [folder...],
     "tcp": {"on": bool, "port": u16 (absent = auto), "bind": ip, "network": bool,
     "token": "<64 hex>", "hosts": [name...], "origins": [origin...]}}}}.
     The vault id is filehist::vault_id (sha256 of the canonical vault path, derived in
     Rust), so a page can never name another vault.
   - Each vault has its own entry and is served only when its own "served" is on (default
     off) AND the master "enabled" is on. The master switch is a kill switch: turning it off
     turns every vault off; turning it on serves no vault by itself.
   - An entry is BOUND to the folder it was made for ("folder" = plugins::dir_identity:
     inode + birth time), the way plugin trust is: another folder at the same path (same id)
     inherits nothing, and a folder without an identity is never served. An entry from
     before per-vault access (no "folder") is honoured as it was — served when the master
     switch was on — and bound on the first boot of that vault (bind_legacy), like
     plugins::bind_legacy.
   - Written only by cfgstore Op::Agent(Change) after `validate`; a generic write naming
     the key (Set / SetIn / MergeIn / InsertIn) is refused in cfgstore::apply, like the
     Security key and the spawn grants.
   - Serving a vault, raising its mode, opening its TCP port, binding it to a network
     address and allowing another Host/Origin LOWER a protection: `needs_consent` says so,
     and `decide` lets such a change through only with the native dialog's answer, which
     names the vault. Switching off and lowering are written at once, no dialog.
   - The TCP token is made here from the OS RNG (new_token), kept only in the app config
     (0600) and never printed: Secret's Debug is redacted.
   - Missing or malformed = the default: off, Suggest, every tool on, no commands, no
     folder filter, TCP off on 127.0.0.1 with an automatic port. */
use crate::consent;
use opensidian_mcp_core::paths::VaultPath;
use opensidian_mcp_core::policy::{tool_spec, Mode, Policy};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::net::IpAddr;
use std::ops::RangeInclusive;
use std::path::Path;

pub const KEY: &str = "agentAccess";

/// most entries in one list (commands, include, exclude, toolsOff)
pub const LIST_MAX: usize = 64;

/// most extra Host names / Origins one vault's TCP listener accepts
pub const ALLOW_MAX: usize = 16;

/// "auto": the TCP listener takes the first free port of this range (documented in
/// design/mcp-design.md §2)
pub const PORT_AUTO: RangeInclusive<u16> = 47210..=47259;

/// the default (and the only non-network) bind address
pub const LOOPBACK: &str = "127.0.0.1";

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

/// a credential: compared and stored, never printed (Debug is redacted). Serialised as
/// the value: it travels only inside cfgstore Ops (the app's own spawner channel).
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: String) -> Secret {
        Secret(s)
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() { "<none>" } else { "<redacted>" })
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// a new TCP token: 32 bytes (256 bits) from the OS RNG, lowercase hex. An RNG failure
/// gives an empty token, which opens nothing (the listener needs a non-empty one).
pub fn new_token() -> Secret {
    let mut b = [0u8; 32];
    match crate::vaultfs::os_random(&mut b) {
        Ok(()) => Secret(hex(&b)),
        Err(e) => {
            eprintln!("[agent] no OS randomness for a token: {e}");
            Secret::default()
        }
    }
}

fn token_ok(t: &str) -> bool {
    t.len() == 64 && t.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// one vault's TCP transport (off by default)
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tcp {
    pub on: bool,
    /// None = auto (first free in PORT_AUTO)
    pub port: Option<u16>,
    /// an IP address; non-loopback only together with `network`
    pub bind: String,
    /// the explicit "reachable from the network" option
    pub network: bool,
    #[serde(skip)]
    pub token: Secret,
    /// extra Host names accepted besides the bound address (e.g. a tailnet name)
    pub hosts: Vec<String>,
    /// Origins accepted (none by default: a request carrying an Origin is refused)
    pub origins: Vec<String>,
}

impl Default for Tcp {
    fn default() -> Tcp {
        Tcp { on: false, port: None, bind: LOOPBACK.into(), network: false, token: Secret::default(), hosts: Vec::new(), origins: Vec::new() }
    }
}

/// one vault's stored policy (the user-facing subset of mcp-core's Policy)
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultAccess {
    /// this vault's own switch (default off)
    pub served: bool,
    /// the folder identity the entry is bound to (None = an entry from before binding)
    pub folder: Option<String>,
    pub mode: String,
    pub tools_off: Vec<String>,
    pub commands: Vec<String>,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub tcp: Tcp,
}

/// the whole stored state
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Access {
    pub enabled: bool,
    pub vaults: std::collections::BTreeMap<String, VaultAccess>,
}

/// which vault a process serves: its id (from the canonical path) and the identity of the
/// folder (None = the filesystem gives none: never served)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub id: String,
    pub folder: Option<String>,
}

impl Key {
    pub fn of(root: &Path) -> Key {
        let canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        Key { id: crate::filehist::vault_id(root), folder: crate::plugins::dir_identity(&canon) }
    }
}

/// One change, as the Settings page asks for it. The vault is filled in by Rust
/// (the window's own vault id), never taken from the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Change {
    /// the master switch (off = every vault off)
    Enabled(bool),
    /// this vault's own switch; on also turns the master switch on
    Served { vault: String, on: bool },
    /// bind the vault's entry to its folder identity (first boot / a new folder at the path)
    Bind { vault: String, folder: String },
    Mode { vault: String, mode: String },
    Tool { vault: String, tool: String, on: bool },
    Commands { vault: String, ids: Vec<String> },
    Folders { vault: String, include: Vec<String>, exclude: Vec<String> },
    TcpOn { vault: String, on: bool },
    /// None = auto
    TcpPort { vault: String, port: Option<u16> },
    TcpBind { vault: String, addr: String, network: bool },
    TcpToken { vault: String, token: Secret },
    TcpAllow { vault: String, hosts: Vec<String>, origins: Vec<String> },
}

impl Change {
    /// the vault a per-vault change is for (None = the master switch)
    pub fn vault(&self) -> Option<&str> {
        match self {
            Change::Enabled(_) => None,
            Change::Served { vault, .. }
            | Change::Bind { vault, .. }
            | Change::Mode { vault, .. }
            | Change::Tool { vault, .. }
            | Change::Commands { vault, .. }
            | Change::Folders { vault, .. }
            | Change::TcpOn { vault, .. }
            | Change::TcpPort { vault, .. }
            | Change::TcpBind { vault, .. }
            | Change::TcpToken { vault, .. }
            | Change::TcpAllow { vault, .. } => Some(vault.as_str()),
        }
    }
}

fn str_list(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).take(LIST_MAX).collect())
        .unwrap_or_default()
}

fn folder_ok(f: &str) -> bool {
    let mut it = f.splitn(2, ':');
    let num = |s: Option<&str>| s.is_some_and(|s| !s.is_empty() && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_digit()));
    f.len() <= 82 && num(it.next()) && num(it.next())
}

/// a bind address as stored or asked for: (normalised address, network flag); Err when
/// it is not an IP address or is non-loopback without the network option
fn bind_of(addr: &str, network: bool) -> Result<(String, bool), String> {
    let ip: IpAddr = addr.parse().map_err(|_| format!("agent access: bind address {addr:?} is not an IP address"))?;
    if ip.is_loopback() {
        return Ok((ip.to_string(), false));
    }
    if !network {
        return Err(format!("agent access: {ip} is reachable from the network; it needs the network option"));
    }
    Ok((ip.to_string(), true))
}

fn host_ok(h: &str) -> bool {
    !h.is_empty() && h.len() <= 253 && h.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

fn origin_ok(o: &str) -> bool {
    let rest = o.strip_prefix("https://").or_else(|| o.strip_prefix("http://"));
    o.len() <= 255
        && rest.is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b)))
}

fn tcp_of(v: &Value) -> Tcp {
    let d = Tcp::default();
    let (bind, network) = v["bind"]
        .as_str()
        .and_then(|b| bind_of(b, v["network"].as_bool() == Some(true)).ok())
        .unwrap_or((d.bind.clone(), false));
    let port = v["port"].as_u64().filter(|p| (1024..=65535).contains(p)).map(|p| p as u16);
    let token = v["token"].as_str().filter(|t| token_ok(t)).map(|t| Secret(t.into())).unwrap_or_default();
    let mut hosts: Vec<String> = str_list(&v["hosts"]).into_iter().map(|h| h.to_ascii_lowercase()).filter(|h| host_ok(h)).collect();
    hosts.truncate(ALLOW_MAX);
    let mut origins: Vec<String> = str_list(&v["origins"]).into_iter().filter(|o| origin_ok(o)).collect();
    origins.truncate(ALLOW_MAX);
    Tcp { on: v["on"].as_bool() == Some(true), port, bind, network, token, hosts, origins }
}

/// one stored entry; `enabled` = the master switch, which decides an old entry's
/// "served" (one written before per-vault access, without "folder" or "served")
fn vault_of(v: &Value, enabled: bool) -> VaultAccess {
    let mode = v["mode"].as_str().and_then(Mode::parse).unwrap_or_default();
    // a malformed "folder" binds the entry to no folder at all (never honoured), not to every one
    let folder = v.get("folder").map(|f| f.as_str().filter(|f| folder_ok(f)).unwrap_or("").to_string());
    let served = match v["served"].as_bool() {
        Some(s) => s,
        None => v.is_object() && v.get("folder").is_none() && enabled,
    };
    VaultAccess {
        served,
        folder,
        mode: mode.as_str().to_string(),
        tools_off: str_list(&v["toolsOff"]).into_iter().filter(|t| tool_spec(t).is_some()).collect(),
        commands: str_list(&v["commands"]).into_iter().filter(|c| SAFE_COMMANDS.contains(&c.as_str())).collect(),
        include: str_list(&v["include"]).into_iter().filter(|p| VaultPath::parse(p).is_ok()).collect(),
        exclude: str_list(&v["exclude"]).into_iter().filter(|p| VaultPath::parse(p).is_ok()).collect(),
        tcp: tcp_of(&v["tcp"]),
    }
}

impl Access {
    pub fn from_cfg(cfg: &Value) -> Access {
        let a = &cfg[KEY];
        let enabled = a["enabled"].as_bool() == Some(true);
        let vaults = a["vaults"]
            .as_object()
            .map(|o| o.iter().map(|(k, v)| (k.clone(), vault_of(v, enabled))).collect())
            .unwrap_or_default();
        Access { enabled, vaults }
    }

    /// the state as the vault at `key` sees it: its entry is dropped (= the defaults) when
    /// it was made for another folder, or is an unbound old entry and this folder has no
    /// identity to bind it to
    pub fn view(&self, key: &Key) -> Access {
        let mut a = self.clone();
        let keep = match a.vaults.get(&key.id) {
            None => true,
            Some(va) => match (&va.folder, &key.folder) {
                (Some(f), Some(k)) => f == k,
                (Some(_), None) => false,
                (None, k) => k.is_some(),
            },
        };
        if !keep {
            a.vaults.remove(&key.id);
        }
        a
    }

    /// true when the vault at `key` is served: the master switch on, and its own entry,
    /// bound to this folder, on
    pub fn served(&self, key: &Key) -> bool {
        self.enabled && self.view(key).vaults.get(&key.id).is_some_and(|va| va.served)
    }

    /// the stored policy of `vault` (defaults when none is stored)
    pub fn vault(&self, vault: &str) -> VaultAccess {
        self.vaults.get(vault).cloned().unwrap_or_else(|| vault_of(&Value::Null, false))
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

    /// the vault (other than `vault`) whose TCP port is `port`, if any
    fn port_owner(&self, vault: &str, port: u16) -> Option<&str> {
        self.vaults.iter().find(|(id, va)| id.as_str() != vault && va.tcp.port == Some(port)).map(|(id, _)| id.as_str())
    }
}

/// the first boot of a vault whose entry has no folder yet (written before per-vault
/// access): the Bind that ties it to this folder. None when there is nothing to bind or
/// the folder has no identity (then the entry is never honoured).
pub fn bind_legacy(a: &Access, key: &Key) -> Option<Change> {
    let va = a.vaults.get(&key.id)?;
    match (&va.folder, &key.folder) {
        (None, Some(f)) => Some(Change::Bind { vault: key.id.clone(), folder: f.clone() }),
        _ => None,
    }
}

/// a per-vault change is written only for a folder with an identity (else it could never
/// be bound to it); switching off always goes through
pub fn require_identity(key: &Key, c: &Change) -> Result<(), String> {
    match c {
        Change::Enabled(_) | Change::Served { on: false, .. } | Change::TcpOn { on: false, .. } => Ok(()),
        _ if key.folder.is_some() => Ok(()),
        _ => Err("agent access: this folder's filesystem gives no stable identity (no birth time), so agent access cannot be set for it".into()),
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

fn allow_list(list: Vec<String>, what: &str, norm: fn(&str) -> String, ok: fn(&str) -> bool) -> Result<Vec<String>, String> {
    if list.len() > ALLOW_MAX {
        return Err(format!("agent access: more than {ALLOW_MAX} allowed {what}s"));
    }
    let mut out: Vec<String> = Vec::new();
    for s in list {
        let n = norm(s.trim());
        if !ok(&n) {
            return Err(format!("agent access: {what} {s:?} is not valid"));
        }
        if !out.contains(&n) {
            out.push(n);
        }
    }
    Ok(out)
}

/// a change the page asked for, checked and normalised; Err = refused, nothing written
pub fn validate(c: Change) -> Result<Change, String> {
    if let Some(v) = c.vault() {
        valid_vault(v)?;
    }
    Ok(match c {
        Change::Enabled(on) => Change::Enabled(on),
        Change::Served { vault, on } => Change::Served { vault, on },
        Change::Bind { vault, folder } => {
            if !folder_ok(&folder) {
                return Err(format!("agent access: bad folder identity {folder:?}"));
            }
            Change::Bind { vault, folder }
        }
        Change::Mode { vault, mode } => {
            let m = Mode::parse(&mode).ok_or_else(|| format!("agent access: unknown mode {mode:?}"))?;
            Change::Mode { vault, mode: m.as_str().into() }
        }
        Change::Tool { vault, tool, on } => {
            let t = tool_spec(&tool).ok_or_else(|| format!("agent access: unknown tool {tool:?}"))?;
            Change::Tool { vault, tool: t.name.into(), on }
        }
        Change::Commands { vault, ids } => {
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
            Change::Folders { vault, include: folders(&include, "include")?, exclude: folders(&exclude, "exclude")? }
        }
        Change::TcpOn { vault, on } => Change::TcpOn { vault, on },
        Change::TcpPort { vault, port } => {
            if let Some(p) = port {
                if p < 1024 {
                    return Err(format!("agent access: port {p} is below 1024"));
                }
            }
            Change::TcpPort { vault, port }
        }
        Change::TcpBind { vault, addr, network } => {
            let (addr, network) = bind_of(&addr, network)?;
            Change::TcpBind { vault, addr, network }
        }
        Change::TcpToken { vault, token } => {
            if !token_ok(token.expose()) {
                return Err("agent access: a token is 64 lowercase hex digits".into());
            }
            Change::TcpToken { vault, token }
        }
        Change::TcpAllow { vault, hosts, origins } => Change::TcpAllow {
            vault,
            hosts: allow_list(hosts, "host", |s| s.to_ascii_lowercase(), host_ok)?,
            origins: allow_list(origins, "origin", str::to_string, origin_ok)?,
        },
    })
}

/// true when `c` lowers a protection: serving a vault (or the master switch going on),
/// raising a vault's mode (Read < Suggest < Edit), opening its TCP port, binding it to a
/// network address, or allowing another Host/Origin. Such a change is written only after
/// the native consent.
pub fn needs_consent(stored: &Access, c: &Change) -> bool {
    match c {
        Change::Enabled(on) => *on && !stored.enabled,
        Change::Served { vault, on } => *on && !(stored.enabled && stored.vault(vault).served),
        Change::Mode { vault, mode } => Mode::parse(mode).is_some_and(|m| m > stored.mode(vault)),
        Change::TcpOn { vault, on } => *on && !stored.vault(vault).tcp.on,
        Change::TcpBind { vault, addr, network } => {
            let t = stored.vault(vault).tcp;
            *network && !(t.network && t.bind == *addr)
        }
        Change::TcpAllow { vault, hosts, origins } => {
            let t = stored.vault(vault).tcp;
            hosts.iter().any(|h| !t.hosts.contains(h)) || origins.iter().any(|o| !t.origins.contains(o))
        }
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

fn port_words(p: Option<u16>) -> String {
    p.map(|p| p.to_string()).unwrap_or_else(|| format!("auto ({}-{})", PORT_AUTO.start(), PORT_AUTO.end()))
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
        Change::TcpOn { vault, .. } => {
            let t = stored.vault(vault).tcp;
            (consent::Kind::Agent, consent::agent_tcp_question(vault_path, &t.bind, &port_words(t.port), t.network))
        }
        Change::TcpBind { vault, addr, network } => {
            let t = stored.vault(vault).tcp;
            (consent::Kind::Agent, consent::agent_tcp_question(vault_path, addr, &port_words(t.port), *network))
        }
        Change::TcpAllow { vault, hosts, origins } => {
            let t = stored.vault(vault).tcp;
            let new_h: Vec<String> = hosts.iter().filter(|h| !t.hosts.contains(h)).cloned().collect();
            let new_o: Vec<String> = origins.iter().filter(|o| !t.origins.contains(o)).cloned().collect();
            (consent::Kind::Agent, consent::agent_allow_question(vault_path, &new_h, &new_o))
        }
        _ => (consent::Kind::Agent, consent::agent_enable_question(vault_path, stored.mode(vault_id).as_str())),
    })
}

/// THE gate of agent_set: validate, then — when the change lowers a protection — ask the
/// native question through `ask` (production: consent::ask_sync; nothing else answers it) and
/// let the change through only on its Allow. Some(change) = write it; None = nothing written.
/// A port another vault already uses is refused before anything is asked.
pub fn set_with(
    stored: &Access,
    c: Change,
    vault_path: &str,
    vault_id: &str,
    ask: impl FnOnce(consent::Kind, consent::Question) -> bool,
) -> Result<Option<Change>, String> {
    let c = validate(c)?;
    if let Change::TcpPort { vault, port: Some(p) } = &c {
        if stored.port_owner(vault, *p).is_some() {
            return Err(format!("agent access: port {p} is already used by another vault"));
        }
    }
    let confirmed = match question(stored, &c, vault_path, vault_id) {
        Some((k, q)) => ask(k, q),
        None => false,
    };
    Ok(decide(stored, c, confirmed))
}

/// the page's request, with the vault filled in by Rust: {"enabled":b} | {"served":b} |
/// {"mode":m} | {"tool":t,"on":b} | {"commands":[..]} | {"include":[..],"exclude":[..]} |
/// {"tcp":b} | {"tcpPort":n|"auto"} | {"tcpBind":ip,"network":b} | {"tcpToken":"regenerate"}
/// | {"tcpAllow":{"hosts":[..],"origins":[..]}}. A "vault" field is never read.
pub fn change_from_page(v: &Value, vault_id: &str) -> Result<Change, String> {
    let vault = vault_id.to_string();
    let list_in = |o: &Value, k: &str, max: usize| -> Result<Vec<String>, String> {
        match &o[k] {
            Value::Null => Ok(Vec::new()),
            Value::Array(a) if a.len() <= max => {
                a.iter().map(|x| x.as_str().map(str::to_string).ok_or_else(|| format!("agent access: {k} must be strings"))).collect()
            }
            _ => Err(format!("agent access: {k} must be a list of at most {max}")),
        }
    };
    let list = |k: &str| list_in(v, k, LIST_MAX);
    if let Some(on) = v["enabled"].as_bool() {
        return Ok(Change::Enabled(on));
    }
    if let Some(on) = v["served"].as_bool() {
        return Ok(Change::Served { vault, on });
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
    if let Some(on) = v["tcp"].as_bool() {
        return Ok(Change::TcpOn { vault, on });
    }
    if let Some(p) = v.get("tcpPort") {
        let port = match p {
            Value::String(s) if s == "auto" => None,
            _ => Some(p.as_u64().and_then(|n| u16::try_from(n).ok()).ok_or("agent access: tcpPort is a port number or \"auto\"")?),
        };
        return Ok(Change::TcpPort { vault, port });
    }
    if let Some(addr) = v["tcpBind"].as_str() {
        return Ok(Change::TcpBind { vault, addr: addr.into(), network: v["network"].as_bool() == Some(true) });
    }
    if v["tcpToken"].as_str() == Some("regenerate") {
        let token = new_token();
        if token.is_empty() {
            return Err("agent access: no OS randomness for a new token".into());
        }
        return Ok(Change::TcpToken { vault, token });
    }
    if let Some(o) = v.get("tcpAllow") {
        return Ok(Change::TcpAllow { vault, hosts: list_in(o, "hosts", ALLOW_MAX)?, origins: list_in(o, "origins", ALLOW_MAX)? });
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

/// the vault's TCP token for its own Settings page (Show / Select), and only there: the one
/// place the token leaves Rust. `a` is the window's view, so an entry made for another
/// folder at the same path yields nothing.
pub fn page_token(a: &Access, vault_id: &str) -> Option<String> {
    let t = &a.vault(vault_id).tcp.token;
    (!t.is_empty()).then(|| t.expose().to_string())
}

/// what the Settings page shows for one vault. `a` is the window's view (Access::view of
/// its key). The token is not in it, only whether one is stored: the page asks for it
/// separately (page_token) when the user presses Show.
pub fn report(a: &Access, vault_id: &str) -> Value {
    let va = a.vault(vault_id);
    json!({
        "enabled": a.enabled,
        "vault": vault_id,
        "served": va.served,
        // the mode in force (a missing or unknown stored value reads as the default, Suggest)
        "mode": a.mode(vault_id).as_str(),
        "toolsOff": va.tools_off,
        "commands": va.commands,
        "include": va.include,
        "exclude": va.exclude,
        "tcp": {
            "on": va.tcp.on,
            "port": va.tcp.port,
            "bind": va.tcp.bind,
            "network": va.tcp.network,
            "tokenSet": !va.tcp.token.is_empty(),
            "hosts": va.tcp.hosts,
            "origins": va.tcp.origins,
            "autoRange": [PORT_AUTO.start(), PORT_AUTO.end()],
        },
        "safeCommands": SAFE_COMMANDS,
        "tools": opensidian_mcp_core::policy::TOOLS.iter().map(|t| json!({"name": t.name, "need": need_str(t.need)})).collect::<Vec<_>>(),
    })
}

/// the record of one vault inside the key's object (created off when absent or not an object)
fn vault_rec<'a>(a: &'a mut Value, id: &str) -> &'a mut Value {
    if !a["vaults"].is_object() {
        a["vaults"] = json!({});
    }
    let r = &mut a["vaults"][id];
    if !r.is_object() {
        *r = json!({"served": false});
    }
    r
}

/// the "tcp" object of a vault record (created when absent or not an object)
fn tcp_rec(r: &mut Value) -> &mut Value {
    if !r["tcp"].is_object() {
        r["tcp"] = json!({});
    }
    &mut r["tcp"]
}

/// every entry written before per-vault access gets the "served" it was read with (the
/// master switch at that moment), so a later master-switch change cannot flip it
fn freeze_legacy(a: &mut Value) {
    let enabled = a["enabled"].as_bool() == Some(true);
    if let Some(vs) = a["vaults"].as_object_mut() {
        for r in vs.values_mut() {
            if let Some(o) = r.as_object_mut() {
                if !o.contains_key("served") {
                    let s = !o.contains_key("folder") && enabled;
                    o.insert("served".into(), json!(s));
                }
            }
        }
    }
}

/// cfgstore::apply's arm for Op::Agent: re-validated here, so even a forged Op cannot
/// write anything but a valid field under the key
pub fn apply(v: &mut Value, c: &Change) {
    let c = match validate(c.clone()) {
        Ok(c) => c,
        Err(e) => return eprintln!("[cfg] refused: {e}"),
    };
    if let Change::TcpPort { vault, port: Some(p) } = &c {
        if Access::from_cfg(v).port_owner(vault, *p).is_some() {
            return eprintln!("[cfg] refused: agent access port {p} is already used by another vault");
        }
    }
    if !v[KEY].is_object() {
        v[KEY] = json!({});
    }
    let a = &mut v[KEY];
    freeze_legacy(a);
    match c {
        Change::Enabled(on) => {
            a["enabled"] = json!(on);
            if !on {
                if let Some(vs) = a["vaults"].as_object_mut() {
                    for r in vs.values_mut().filter(|r| r.is_object()) {
                        r["served"] = json!(false);
                    }
                }
            }
        }
        Change::Served { vault, on } => {
            vault_rec(a, &vault)["served"] = json!(on);
            if on {
                a["enabled"] = json!(true);
            }
        }
        Change::Bind { vault, folder } => {
            if !a["vaults"].is_object() {
                a["vaults"] = json!({});
            }
            let r = &mut a["vaults"][&vault];
            // None = no entry; Some(None) = an entry not bound yet; Some(Some(same?))
            let cur = r.as_object().map(|o| o.get("folder").map(|f| f.as_str() == Some(folder.as_str())));
            match cur {
                // bound to this folder already: nothing to do
                Some(Some(true)) => {}
                // an old entry: it keeps its settings (and the "served" frozen above)
                Some(None) => r["folder"] = json!(folder),
                // none, or another folder's: a fresh entry, off
                None | Some(Some(false)) => *r = json!({"folder": folder, "served": false}),
            }
        }
        Change::Mode { vault, mode } => vault_rec(a, &vault)["mode"] = json!(mode),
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
        Change::Commands { vault, ids } => vault_rec(a, &vault)["commands"] = json!(ids),
        Change::Folders { vault, include, exclude } => {
            let r = vault_rec(a, &vault);
            r["include"] = json!(include);
            r["exclude"] = json!(exclude);
        }
        Change::TcpOn { vault, on } => tcp_rec(vault_rec(a, &vault))["on"] = json!(on),
        Change::TcpPort { vault, port } => {
            let t = tcp_rec(vault_rec(a, &vault));
            match port {
                Some(p) => t["port"] = json!(p),
                None => {
                    if let Some(o) = t.as_object_mut() {
                        o.remove("port");
                    }
                }
            }
        }
        Change::TcpBind { vault, addr, network } => {
            let t = tcp_rec(vault_rec(a, &vault));
            t["bind"] = json!(addr);
            t["network"] = json!(network);
        }
        Change::TcpToken { vault, token } => tcp_rec(vault_rec(a, &vault))["token"] = json!(token.expose()),
        Change::TcpAllow { vault, hosts, origins } => {
            let t = tcp_rec(vault_rec(a, &vault));
            t["hosts"] = json!(hosts);
            t["origins"] = json!(origins);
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

    // ---- per-vault access (each vault its own config, default off) and its TCP transport ----

    const W: &str = "fedcba9876543210fedcba9876543210";
    const FA: &str = "11:22";
    const FB: &str = "33:44";

    fn key(id: &str, folder: Option<&str>) -> Key {
        Key { id: id.into(), folder: folder.map(str::to_string) }
    }

    /// `ops` applied through cfgstore (the only writer), read back
    fn write(tag: &str, start: Value, ops: &[Change]) -> Access {
        let d = tmp(tag);
        let (cfg, locks) = (d.join(".opensidian.json"), d.join("locks"));
        fs::write(&cfg, start.to_string()).unwrap();
        let ops: Vec<Op> = ops.iter().cloned().map(Op::Agent).collect();
        update_in(&locks, &cfg, &ops).unwrap();
        Access::from_cfg(&read_value_in(&locks, &cfg))
    }

    #[test]
    fn agent_vault_without_a_stored_entry_is_not_served() {
        let (a, b) = (key(V, Some(FA)), key(W, Some(FB)));
        // the master switch alone serves no vault
        let acc = Access::from_cfg(&json!({KEY: {"enabled": true}}));
        assert!(!acc.served(&a) && !acc.served(&b));
        assert!(!Access::default().served(&a));
        assert_eq!(report(&acc.view(&a), V)["served"], false);
        // vault A on: A is served, B (no entry) is not
        let acc = Access::from_cfg(&json!({KEY: {"enabled": true, "vaults": {V: {"folder": FA, "served": true}}}}));
        assert!(acc.served(&a));
        assert!(!acc.served(&b), "enabling vault A must not serve vault B");
        // the master switch off serves nothing, whatever a vault says
        let acc = Access::from_cfg(&json!({KEY: {"enabled": false, "vaults": {V: {"folder": FA, "served": true}}}}));
        assert!(!acc.served(&a));
        // a stored entry that never said "served" (written by this version) is off
        let acc = Access::from_cfg(&json!({KEY: {"enabled": true, "vaults": {V: {"folder": FA, "mode": "edit"}}}}));
        assert!(!acc.served(&a));
    }

    #[test]
    fn agent_enabling_vault_a_leaves_vault_b_off() {
        let (a, b) = (key(V, Some(FA)), key(W, Some(FB)));
        let on_a = [Change::Bind { vault: V.into(), folder: FA.into() }, Change::Served { vault: V.into(), on: true }];
        // from nothing
        let acc = write("iso1", json!({}), &on_a);
        assert!(acc.enabled && acc.served(&a));
        assert!(!acc.served(&b));
        // B has an entry from before per-vault access while access was off: it stays off
        let acc = write("iso2", json!({KEY: {"enabled": false, "vaults": {W: {"mode": "edit"}}}}), &on_a);
        assert!(acc.served(&a));
        assert!(!acc.served(&b), "a pre-upgrade entry of B is not switched on by A");
        // B configured (mode, tools) but never switched on: still off
        let acc = write(
            "iso3",
            json!({}),
            &[
                Change::Bind { vault: W.into(), folder: FB.into() },
                Change::Mode { vault: W.into(), mode: "read".into() },
                on_a[0].clone(),
                on_a[1].clone(),
            ],
        );
        assert!(acc.served(&a) && !acc.served(&b));
        assert_eq!(acc.view(&b).mode(W), Mode::Read);
        // the master switch off turns every vault off; switching A on again does not bring B back
        let both = write(
            "iso4",
            json!({}),
            &[
                Change::Bind { vault: W.into(), folder: FB.into() },
                Change::Served { vault: W.into(), on: true },
                on_a[0].clone(),
                on_a[1].clone(),
                Change::Enabled(false),
                on_a[1].clone(),
            ],
        );
        assert!(both.served(&a));
        assert!(!both.served(&b), "the kill switch turned B off; only B's own switch turns it on");
        // switching a vault off is that vault only
        let acc = write(
            "iso5",
            json!({}),
            &[
                Change::Bind { vault: W.into(), folder: FB.into() },
                Change::Served { vault: W.into(), on: true },
                on_a[0].clone(),
                on_a[1].clone(),
                Change::Served { vault: V.into(), on: false },
            ],
        );
        assert!(!acc.served(&a) && acc.served(&b));
    }

    #[test]
    fn agent_entry_is_bound_to_the_folder_identity() {
        let stored = json!({KEY: {"enabled": true, "vaults": {V: {"folder": FA, "served": true, "mode": "edit", "commands": ["graph:open"],
            "tcp": {"on": true, "port": 47300, "token": "ab".repeat(32)}}}}});
        let acc = Access::from_cfg(&stored);
        assert!(acc.served(&key(V, Some(FA))));
        // another folder at the same path (same vault id) inherits nothing
        let other = key(V, Some("99:1"));
        assert!(!acc.served(&other));
        let view = acc.view(&other);
        assert_eq!(view.mode(V), Mode::Suggest);
        assert!(view.vault(V).commands.is_empty());
        assert!(!view.vault(V).tcp.on && view.vault(V).tcp.token.is_empty() && view.vault(V).tcp.port.is_none());
        assert_eq!(report(&view, V)["mode"], "suggest");
        // a folder without an identity (no birth time) is never served
        assert!(!acc.served(&key(V, None)));
        // the id is the canonical path's, the folder the directory's identity
        let d = tmp("fid");
        let k = Key::of(&d);
        assert_eq!(k.id, crate::filehist::vault_id(&d));
        assert_eq!(k.folder, crate::plugins::dir_identity(&d.canonicalize().unwrap()));
        // binding to another folder replaces the old entry with a fresh, off one
        let acc = write("rebind", stored, &[Change::Bind { vault: V.into(), folder: "99:1".into() }]);
        assert!(!acc.served(&other));
        assert_eq!(acc.view(&other).vault(V).commands, Vec::<String>::new());
        assert!(acc.view(&other).vault(V).tcp.token.is_empty());
        assert!(!acc.served(&key(V, Some(FA))), "the old folder's entry is gone");
    }

    #[test]
    fn agent_legacy_entries_are_bound_on_first_boot() {
        // before per-vault access: a vault entry with no folder, served by the global switch
        let old = json!({KEY: {"enabled": true, "vaults": {V: {"mode": "edit"}}}});
        let acc = Access::from_cfg(&old);
        let a = key(V, Some(FA));
        assert!(acc.served(&a), "honoured for a folder with an identity, until it is bound");
        assert!(!acc.served(&key(V, None)), "never for a folder without one");
        let bind = bind_legacy(&acc, &a).expect("the first boot binds it");
        assert_eq!(bind, Change::Bind { vault: V.into(), folder: FA.into() });
        assert!(bind_legacy(&acc, &key(V, None)).is_none());
        let acc = write("legacy", old, &[bind]);
        assert!(acc.served(&a));
        assert_eq!(acc.view(&a).mode(V), Mode::Edit, "the settings are kept");
        assert_eq!(acc.vault(V).folder.as_deref(), Some(FA));
        assert!(bind_legacy(&acc, &a).is_none(), "bound once");
        assert!(!acc.served(&key(V, Some("99:1"))), "after binding another folder at the path inherits nothing");
        // access was off: the bound entry is off
        let acc = write("legacy-off", json!({KEY: {"enabled": false, "vaults": {V: {"mode": "edit"}}}}), &[Change::Bind { vault: V.into(), folder: FA.into() }]);
        assert!(!acc.served(&a));
        let frozen = write("legacy-off2", json!({KEY: {"enabled": false, "vaults": {V: {}}}}), &[Change::Enabled(true)]);
        assert!(!frozen.vault(V).served, "an old entry keeps the state it had when the master switch is turned on");
        // nothing stored: nothing to bind
        assert!(bind_legacy(&Access::default(), &a).is_none());
    }

    #[test]
    fn agent_per_vault_changes_need_a_folder_identity() {
        let none = key(V, None);
        assert!(require_identity(&none, &Change::Served { vault: V.into(), on: true }).is_err());
        assert!(require_identity(&none, &Change::TcpOn { vault: V.into(), on: true }).is_err());
        assert!(require_identity(&none, &Change::Mode { vault: V.into(), mode: "edit".into() }).is_err());
        // switching off never needs one
        assert!(require_identity(&none, &Change::Served { vault: V.into(), on: false }).is_ok());
        assert!(require_identity(&none, &Change::Enabled(false)).is_ok());
        assert!(require_identity(&key(V, Some(FA)), &Change::Served { vault: V.into(), on: true }).is_ok());
        // the folder a Bind records has the identity shape
        assert!(validate(Change::Bind { vault: V.into(), folder: "x".into() }).is_err());
        assert!(validate(Change::Bind { vault: V.into(), folder: FA.into() }).is_ok());
    }

    #[test]
    fn agent_serving_a_vault_and_opening_a_port_need_consent_naming_the_vault() {
        let off = Access::default();
        let served = Access::from_cfg(&json!({KEY: {"enabled": true, "vaults": {V: {"folder": FA, "served": true}}}}));
        let asked = |stored: &Access, c: Change| -> Option<String> {
            let mut seen = None;
            let out = set_with(stored, c, "/my/vault A", V, |_, q| {
                seen = Some(q.body().to_string());
                false
            });
            assert_eq!(out, Ok(None), "a change that asks writes nothing without the Allow");
            seen
        };
        // serving: asks, names the vault; without Allow nothing is written
        let on = Change::Served { vault: V.into(), on: true };
        let q = asked(&off, on.clone()).expect("serving a vault asks");
        assert!(q.contains("/my/vault A"), "{q}");
        assert_eq!(set_with(&off, on.clone(), "/v", V, |_, _| false), Ok(None));
        assert_eq!(set_with(&off, on.clone(), "/v", V, |_, _| true), Ok(Some(on.clone())));
        // the master on but this vault off still asks
        assert!(needs_consent(&Access { enabled: true, ..Access::default() }, &on));
        // already served, or switching off: no question
        assert!(!needs_consent(&served, &on));
        assert!(!needs_consent(&served, &Change::Served { vault: V.into(), on: false }));
        // raising the mode of the vault asks (existing rule, per vault)
        assert!(needs_consent(&served, &Change::Mode { vault: V.into(), mode: "edit".into() }));
        // opening the TCP port asks, naming the vault and the loopback address
        let tcp = Change::TcpOn { vault: V.into(), on: true };
        let q = asked(&served, tcp.clone()).expect("opening a port asks");
        assert!(q.contains("/my/vault A") && q.contains("127.0.0.1"), "{q}");
        assert!(!q.contains("reachable from the network"), "loopback is not network: {q}");
        assert_eq!(set_with(&served, tcp.clone(), "/v", V, |_, _| false), Ok(None));
        assert!(!needs_consent(&served, &Change::TcpOn { vault: V.into(), on: false }));
        // a non-loopback address asks with its own text
        let net = Change::TcpBind { vault: V.into(), addr: "100.64.1.2".into(), network: true };
        let q = asked(&served, net.clone()).expect("a network address asks");
        assert!(q.contains("/my/vault A") && q.contains("100.64.1.2") && q.contains("reachable from the network"), "{q}");
        assert_eq!(set_with(&served, net, "/v", V, |_, _| false), Ok(None));
        // back to loopback: no question
        assert!(!needs_consent(&served, &Change::TcpBind { vault: V.into(), addr: "127.0.0.1".into(), network: false }));
        // allowing another Host or Origin widens who may talk to it: asks
        assert!(needs_consent(&served, &Change::TcpAllow { vault: V.into(), hosts: vec!["notes.tailnet.ts.net".into()], origins: vec![] }));
        assert!(!needs_consent(&served, &Change::TcpAllow { vault: V.into(), hosts: vec![], origins: vec![] }));
        // a new token or another port lowers nothing
        assert!(!needs_consent(&served, &Change::TcpToken { vault: V.into(), token: new_token() }));
        assert!(!needs_consent(&served, &Change::TcpPort { vault: V.into(), port: Some(47300) }));
    }

    #[test]
    fn agent_non_loopback_bind_needs_the_network_option() {
        let bind = |addr: &str, network: bool| validate(Change::TcpBind { vault: V.into(), addr: addr.into(), network });
        assert!(bind("127.0.0.1", false).is_ok());
        assert!(bind("::1", false).is_ok());
        for addr in ["100.64.1.2", "0.0.0.0", "::", "192.168.1.5"] {
            assert!(bind(addr, false).is_err(), "{addr} without the network option");
            assert!(bind(addr, true).is_ok(), "{addr} with it");
        }
        // loopback never carries the network flag
        assert_eq!(bind("127.0.0.1", true), Ok(Change::TcpBind { vault: V.into(), addr: "127.0.0.1".into(), network: false }));
        for bad in ["localhost", "", "127.0.0.1:80", "1.2.3"] {
            assert!(bind(bad, false).is_err(), "{bad:?}");
        }
        // stored: a non-loopback address without the flag is read as loopback
        let acc = Access::from_cfg(&json!({KEY: {"vaults": {V: {"folder": FA, "tcp": {"bind": "0.0.0.0"}}}}}));
        assert_eq!(acc.vault(V).tcp.bind, "127.0.0.1");
        assert!(!acc.vault(V).tcp.network);
        let acc = Access::from_cfg(&json!({KEY: {"vaults": {V: {"folder": FA, "tcp": {"bind": "100.64.1.2", "network": true}}}}}));
        assert_eq!((acc.vault(V).tcp.bind.as_str(), acc.vault(V).tcp.network), ("100.64.1.2", true));
        // the default
        assert_eq!(Access::default().vault(V).tcp.bind, "127.0.0.1");
    }

    #[test]
    fn agent_tcp_port_is_checked_and_not_shared_between_vaults() {
        let port = |p: Option<u16>| validate(Change::TcpPort { vault: V.into(), port: p });
        assert!(port(None).is_ok(), "auto");
        assert!(port(Some(47300)).is_ok());
        assert!(port(Some(80)).is_err() && port(Some(0)).is_err());
        assert!(PORT_AUTO.contains(&47210) && PORT_AUTO.contains(&47259));
        let other = Access::from_cfg(&json!({KEY: {"vaults": {W: {"folder": FB, "tcp": {"port": 47300}}}}}));
        let r = set_with(&other, Change::TcpPort { vault: V.into(), port: Some(47300) }, "/v", V, |_, _| true);
        assert!(r.is_err(), "{r:?}");
        assert!(set_with(&other, Change::TcpPort { vault: V.into(), port: Some(47301) }, "/v", V, |_, _| true).is_ok());
        // a forged op naming the other vault's port writes nothing
        let mut v = json!({KEY: {"vaults": {W: {"folder": FB, "tcp": {"port": 47300}}, V: {"folder": FA, "served": true}}}});
        crate::cfgstore::apply(&mut v, &[Op::Agent(Change::TcpPort { vault: V.into(), port: Some(47300) })]);
        assert_eq!(Access::from_cfg(&v).vault(V).tcp.port, None);
        crate::cfgstore::apply(&mut v, &[Op::Agent(Change::TcpPort { vault: V.into(), port: Some(47301) })]);
        assert_eq!(Access::from_cfg(&v).vault(V).tcp.port, Some(47301));
    }

    #[test]
    fn agent_tcp_token_is_random_hex_and_never_printed() {
        let (t1, t2) = (new_token(), new_token());
        assert_eq!(t1.expose().len(), 64, "256 bits");
        assert!(t1.expose().bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        assert_ne!(t1, t2);
        let c = Change::TcpToken { vault: V.into(), token: t1.clone() };
        assert!(!format!("{c:?}").contains(t1.expose()), "Debug of a change hides the token");
        let acc = write("tok", json!({}), &[Change::Bind { vault: V.into(), folder: FA.into() }, c]);
        assert_eq!(acc.vault(V).tcp.token, t1);
        assert!(!format!("{acc:?}").contains(t1.expose()), "Debug of the state hides the token");
        // only a well-formed token is written
        assert!(validate(Change::TcpToken { vault: V.into(), token: Secret::new("abc".into()) }).is_err());
        // the page asks for a new one; Rust makes it
        let Change::TcpToken { token, .. } = change_from_page(&json!({"tcpToken": "regenerate"}), V).unwrap() else { panic!() };
        assert_eq!(token.expose().len(), 64);
        // the Settings page of the vault sees its own token (to copy it), nothing else does:
        // only on an explicit request, never in the general report
        assert_eq!(page_token(&acc.view(&key(V, Some(FA))), V).as_deref(), Some(t1.expose()));
        assert_eq!(page_token(&acc.view(&key(V, Some(FB))), V), None, "another folder at the path sees no token");
        let rep = report(&acc.view(&key(V, Some(FA))), V);
        assert_eq!(rep["tcp"]["tokenSet"], true);
        assert!(!rep.to_string().contains(t1.expose()), "the report never carries the token");
    }

    #[test]
    fn agent_page_changes_are_for_the_window_vault() {
        assert_eq!(change_from_page(&json!({"served": true}), V), Ok(Change::Served { vault: V.into(), on: true }));
        assert_eq!(change_from_page(&json!({"tcp": true}), V), Ok(Change::TcpOn { vault: V.into(), on: true }));
        assert_eq!(change_from_page(&json!({"tcpPort": 47301}), V), Ok(Change::TcpPort { vault: V.into(), port: Some(47301) }));
        assert_eq!(change_from_page(&json!({"tcpPort": "auto"}), V), Ok(Change::TcpPort { vault: V.into(), port: None }));
        assert_eq!(
            change_from_page(&json!({"tcpBind": "100.64.1.2", "network": true}), V),
            Ok(Change::TcpBind { vault: V.into(), addr: "100.64.1.2".into(), network: true })
        );
        // the page cannot name a vault: a "vault" field is ignored
        assert_eq!(change_from_page(&json!({"served": true, "vault": W}), V), Ok(Change::Served { vault: V.into(), on: true }));
    }
}
