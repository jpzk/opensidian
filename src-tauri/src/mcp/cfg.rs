// SPDX-License-Identifier: GPL-3.0-or-later
/* Agent access (MCP) settings — the ONE reader and writer of the "agentAccess" key of
   ~/.opensidian.json (design/mcp-design.md §3 "Where state lives").

   - Stored in the app config through cfgstore, NEVER in a vault's .obsidian/: a synced,
     shared or downloaded vault must not be able to switch agent access on or raise its
     mode. Nothing under a vault is read here.
   - Shape: {"perVault": true, "enabled": bool (legacy), "vaults": {"<vault id>": {"folder": "<ino>:<birth ns>",
     "served": bool, "mode": "read"|"suggest"|"edit", "toolsOff": [name...],
     "commands": [id...], "include": [folder...], "exclude": [folder...],
     "tcp": {"on": bool, "port": u16 (absent = auto), "bind": ip, "network": bool,
     "token": "<64 hex>", "hosts": [name...], "origins": [origin...]}}}}.
     The vault id is filehist::vault_id (sha256 of the canonical vault path, derived in
     Rust), so a page can never name another vault.
   - Each vault has its own entry and is served only when its own "served" is on (default
     off). There is no master switch any more (#563): the Settings switch is the open
     vault's own, and turning vault A on never serves vault B.
   - MIGRATION (never widen): a config without the marker "perVault": true was written by a
     build with the master switch "enabled", where a vault was served only when BOTH the
     master switch and its own "served" were on. Such a config is read with exactly that
     rule (Access::from_cfg, migrate), so each vault keeps what it had and nothing more:
     master on + vault switched on (consented) -> on; master on + vault never switched on ->
     off; master off -> every vault off. The first write (agent_sync makes one at boot:
     Change::Migrate) stores that result as each vault's "served" and sets the marker; from
     then on "enabled" is never read. It stays on disk unchanged, so an older build (which
     reads enabled && served) still serves at most what this one does.
   - An entry is BOUND to the folder it was made for ("folder" = plugins::dir_identity:
     inode + birth time), the way plugin trust is: another folder at the same path (same id)
     inherits nothing, and a folder without an identity is never served. An entry from
     before per-vault access (no "folder") is honoured as it was — served when the master
     switch was on (MIGRATION) — and bound on the first boot of that vault (bind_legacy), like
     plugins::bind_legacy.
   - Written only by cfgstore Op::Agent(Change) after `validate`; a generic write naming
     the key (Set / SetIn / MergeIn / InsertIn) is refused in cfgstore::apply, like the
     Security key and the spawn grants.
   - EVERY change a page asks for (switching on and off, the mode up and down, tools,
     commands, folders, the TCP port, address, names and token, the coarse Read all / Write
     all switches) is written only after the native Agent dialog's Allow, which shows the
     vault and each change as before -> after (page_rule, page_question, PAGE_GATE).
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
    /// when the token was made (ms since 1970; None = before this was recorded). Shown in
    /// Settings instead of the token.
    pub token_created: Option<u64>,
    /// extra Host names accepted besides the bound address (e.g. a tailnet name)
    pub hosts: Vec<String>,
    /// Origins accepted (none by default: a request carrying an Origin is refused)
    pub origins: Vec<String>,
}

impl Default for Tcp {
    fn default() -> Tcp {
        Tcp { on: false, port: None, bind: LOOPBACK.into(), network: false, token: Secret::default(), token_created: None, hosts: Vec::new(), origins: Vec::new() }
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
    /// "Always deny": refusals never asked about again (see ask_key_ok), refused silently
    pub ask_deny: Vec<String>,
}

/// the whole stored state
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Access {
    /// the marker "perVault" was on disk: the stored "served" values are per vault already
    /// (false = read through the old master switch; Change::Migrate stores the result)
    pub per_vault: bool,
    /// each vault's entry; its "served" is the ONLY switch that serves it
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
    /// store the per-vault result of the old master switch (MIGRATION) and the marker; Rust's
    /// own bookkeeping at boot, never from a page. Changes nothing a vault is served.
    Migrate,
    /// this vault's own switch (the Settings top switch): on serves this vault and no other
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
    /// the coarse switches of Settings: "Read all" (served, Read mode, every reading tool on),
    /// "Write all" / "Read & write" (served, Edit mode, every reading and writing tool on).
    /// Write needs Read (the writing tools work on notes the agent reads first): write on
    /// turns read on, read off turns write off (the vault is no longer served).
    Access { vault: String, read: bool, write: bool },
    /// the "Always deny" list of refused calls (mcp::denied): written by the denied-call
    /// dialog's Always deny, shortened from Settings
    AskDeny { vault: String, keys: Vec<String> },
}

impl Change {
    /// the vault a per-vault change is for (None = Migrate, which is for none)
    pub fn vault(&self) -> Option<&str> {
        match self {
            Change::Migrate => None,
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
            | Change::TcpAllow { vault, .. }
            | Change::Access { vault, .. }
            | Change::AskDeny { vault, .. } => Some(vault.as_str()),
        }
    }
}

fn str_list(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).take(LIST_MAX).collect())
        .unwrap_or_default()
}

/// the longest "Always deny" key
pub const ASK_KEY_MAX: usize = 300;

/// an "Always deny" key (mcp-core Policy::deny_key): a tool that exists, then optionally
/// ":" and the command id / folder / path it is about, printable and bounded
pub fn ask_key_ok(k: &str) -> bool {
    let (tool, rest) = match k.split_once(':') {
        Some((t, r)) => (t, Some(r)),
        None => (k, None),
    };
    k.len() <= ASK_KEY_MAX
        && tool_spec(tool).is_some()
        && rest.is_none_or(|r| !r.is_empty())
        && !k.chars().any(char::is_control)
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
    let token_created = if token.is_empty() { None } else { v["tokenCreated"].as_u64() };
    Tcp { on: v["on"].as_bool() == Some(true), port, bind, network, token, token_created, hosts, origins }
}

/// THE migration rule (pure): whether a stored entry is served. `legacy` = Some(the old
/// master switch "enabled") for a config without the "perVault" marker, None after it.
/// Before the marker a vault was served only with the master switch AND its own "served"
/// on (an entry from before per-vault access, with neither "folder" nor "served", counted
/// as on), so that is what it keeps: never more. After the marker only its own "served"
/// counts, and an entry without one is off.
pub fn served_of(v: &Value, legacy: Option<bool>) -> bool {
    match legacy {
        None => v["served"].as_bool() == Some(true),
        Some(enabled) => {
            let own = match v["served"].as_bool() {
                Some(s) => s,
                None => v.is_object() && v.get("folder").is_none(),
            };
            enabled && own
        }
    }
}

/// the marker: the stored "served" values are per vault (written by Change::Migrate)
fn per_vault_of(a: &Value) -> bool {
    a["perVault"].as_bool() == Some(true)
}

/// one stored entry; `legacy` as in served_of
fn vault_of(v: &Value, legacy: Option<bool>) -> VaultAccess {
    let mode = v["mode"].as_str().and_then(Mode::parse).unwrap_or_default();
    // a malformed "folder" binds the entry to no folder at all (never honoured), not to every one
    let folder = v.get("folder").map(|f| f.as_str().filter(|f| folder_ok(f)).unwrap_or("").to_string());
    let served = served_of(v, legacy);
    VaultAccess {
        served,
        folder,
        mode: mode.as_str().to_string(),
        tools_off: str_list(&v["toolsOff"]).into_iter().filter(|t| tool_spec(t).is_some()).collect(),
        commands: str_list(&v["commands"]).into_iter().filter(|c| SAFE_COMMANDS.contains(&c.as_str())).collect(),
        include: str_list(&v["include"]).into_iter().filter(|p| VaultPath::parse(p).is_ok()).collect(),
        exclude: str_list(&v["exclude"]).into_iter().filter(|p| VaultPath::parse(p).is_ok()).collect(),
        tcp: tcp_of(&v["tcp"]),
        ask_deny: str_list(&v["askDeny"]).into_iter().filter(|k| ask_key_ok(k)).collect(),
    }
}

impl Access {
    pub fn from_cfg(cfg: &Value) -> Access {
        let a = &cfg[KEY];
        let per_vault = per_vault_of(a);
        // the old master switch is read only for a config from before the marker (MIGRATION)
        let legacy = (!per_vault).then(|| a["enabled"].as_bool() == Some(true));
        let vaults = a["vaults"]
            .as_object()
            .map(|o| o.iter().map(|(k, v)| (k.clone(), vault_of(v, legacy))).collect())
            .unwrap_or_default();
        Access { per_vault, vaults }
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

    /// true when the vault at `key` is served: its OWN entry, bound to this folder, is on.
    /// No other vault's switch counts (#563).
    pub fn served(&self, key: &Key) -> bool {
        self.view(key).vaults.get(&key.id).is_some_and(|va| va.served)
    }

    /// true when any vault is served (the bridge's early answer when no vault is named)
    pub fn any_served(&self) -> bool {
        self.vaults.values().any(|va| va.served)
    }

    /// the stored policy of `vault` (defaults when none is stored)
    pub fn vault(&self, vault: &str) -> VaultAccess {
        self.vaults.get(vault).cloned().unwrap_or_else(|| vault_of(&Value::Null, None))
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
        Change::Migrate | Change::Served { on: false, .. } | Change::TcpOn { on: false, .. } => Ok(()),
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
        Change::Migrate => Change::Migrate,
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
        // write without read is read and write
        Change::Access { vault, read, write } => Change::Access { vault, read: read || write, write },
        Change::AskDeny { vault, keys } => {
            if keys.len() > LIST_MAX {
                return Err(format!("agent access: more than {LIST_MAX} never-ask entries"));
            }
            let mut out: Vec<String> = Vec::new();
            for k in keys {
                if !ask_key_ok(&k) {
                    return Err(format!("agent access: never-ask entry {k:?} is not valid"));
                }
                if !out.contains(&k) {
                    out.push(k);
                }
            }
            Change::AskDeny { vault, keys: out }
        }
    })
}

/// true when `c` lowers a protection: serving a vault (its own switch going on),
/// raising a vault's mode (Read < Suggest < Edit), turning a switched-off tool on, allowing
/// another command, opening its TCP port, binding it to a network address, allowing another
/// Host/Origin, or a coarse switch going on. EVERY page change is asked about (page_rule);
/// this only picks the dialog's heading.
pub fn needs_consent(stored: &Access, c: &Change) -> bool {
    match c {
        Change::Tool { vault, tool, on } => *on && stored.vault(vault).tools_off.contains(tool),
        Change::Commands { vault, ids } => {
            let have = stored.vault(vault).commands;
            ids.iter().any(|i| !have.contains(i))
        }
        Change::Access { vault, read, write } => {
            let (r, w) = stored.read_write(vault);
            (*read && !r) || (*write && !w)
        }
        Change::Served { vault, on } => *on && !stored.vault(vault).served,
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

/// what a page (any script in a webview: the Settings page, a plugin, the devtools) may do
/// with a change. Matched WITHOUT a wildcard: a new variant does not build until it states
/// its rule here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageRule {
    /// written only after the native Agent dialog's Allow, which shows it as before -> after
    Ask,
    /// Rust's own bookkeeping; refused from a page
    NotFromPage,
}

pub fn page_rule(c: &Change) -> PageRule {
    match c {
        Change::Bind { .. } | Change::Migrate => PageRule::NotFromPage,
        Change::Served { .. }
        | Change::Mode { .. }
        | Change::Tool { .. }
        | Change::Commands { .. }
        | Change::Folders { .. }
        | Change::TcpOn { .. }
        | Change::TcpPort { .. }
        | Change::TcpBind { .. }
        | Change::TcpToken { .. }
        | Change::TcpAllow { .. }
        | Change::Access { .. }
        | Change::AskDeny { .. } => PageRule::Ask,
    }
}

fn port_words(p: Option<u16>) -> String {
    p.map(|p| p.to_string()).unwrap_or_else(|| format!("auto ({}-{})", PORT_AUTO.start(), PORT_AUTO.end()))
}

fn on_off(b: bool) -> &'static str {
    if b {
        "on"
    } else {
        "off"
    }
}

/// a list of (validated) page values for the dialog: Debug-quoted, so no value can fake a line
fn listed(l: &[String]) -> String {
    if l.is_empty() {
        "(none)".into()
    } else {
        l.iter().map(|s| format!("{s:?}")).collect::<Vec<_>>().join(", ")
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// the stored state as config JSON (token included: it never leaves Rust), so a change can be
/// tried in memory through `apply` — the one writer — before it is asked about
fn to_cfg(a: &Access) -> Value {
    let mut vaults = serde_json::Map::new();
    for (id, va) in &a.vaults {
        let mut tcp = json!({"on": va.tcp.on, "bind": va.tcp.bind, "network": va.tcp.network,
            "hosts": va.tcp.hosts, "origins": va.tcp.origins});
        if let Some(p) = va.tcp.port {
            tcp["port"] = json!(p);
        }
        if !va.tcp.token.is_empty() {
            tcp["token"] = json!(va.tcp.token.expose());
        }
        if let Some(c) = va.tcp.token_created {
            tcp["tokenCreated"] = json!(c);
        }
        let mut r = json!({"served": va.served, "mode": va.mode, "toolsOff": va.tools_off, "commands": va.commands,
            "include": va.include, "exclude": va.exclude, "tcp": tcp, "askDeny": va.ask_deny});
        if let Some(f) = &va.folder {
            r["folder"] = json!(f);
        }
        vaults.insert(id.clone(), r);
    }
    // the "served" values in memory are per vault already (from_cfg applied the old rule)
    json!({KEY: {"perVault": true, "vaults": vaults}})
}

/// `stored` with the (validated) change applied, exactly as cfgstore would write it
pub(super) fn step(stored: &Access, c: &Change) -> Access {
    let mut v = to_cfg(stored);
    apply(&mut v, c);
    Access::from_cfg(&v)
}

/// a tool the coarse "Read all" switch turns on / "Write all" adds
fn reading_tool(t: &opensidian_mcp_core::policy::ToolSpec) -> bool {
    matches!(t.need, opensidian_mcp_core::policy::Need::Mode(Mode::Read))
}
fn writing_tool(t: &opensidian_mcp_core::policy::ToolSpec) -> bool {
    matches!(t.need, opensidian_mcp_core::policy::Need::Mode(Mode::Suggest | Mode::Edit))
}

impl Access {
    /// the coarse switches as Settings shows them: (Read all, Write all). Read all = the vault
    /// is served and no reading tool is off; Write all = that, Edit mode and no writing tool off.
    pub fn read_write(&self, vault: &str) -> (bool, bool) {
        let va = self.vault(vault);
        let off = |f: fn(&opensidian_mcp_core::policy::ToolSpec) -> bool| {
            opensidian_mcp_core::policy::TOOLS.iter().any(|t| f(t) && va.tools_off.iter().any(|o| o == t.name))
        };
        let read = va.served && !off(reading_tool);
        (read, read && self.mode(vault) == Mode::Edit && !off(writing_tool))
    }
}

/// what the native dialog says about going from `a` to `b` (vault `id`): one line per field
/// that differs, "what: before -> after". Empty = nothing changes.
pub fn describe(a: &Access, b: &Access, id: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (va, vb) = (a.vault(id), b.vault(id));
    let (rwa, rwb) = (a.read_write(id), b.read_write(id));
    if rwa.0 != rwb.0 {
        out.push(format!("Read all: {} -> {}", on_off(rwa.0), on_off(rwb.0)));
    }
    if rwa.1 != rwb.1 {
        out.push(format!("Write all: {} -> {}", on_off(rwa.1), on_off(rwb.1)));
    }
    let (sa, sb) = (va.served, vb.served);
    if sa != sb {
        let yn = |s: bool| if s { "yes" } else { "no" };
        out.push(format!("This vault served to agents: {} -> {}", yn(sa), yn(sb)));
    }
    if a.mode(id) != b.mode(id) {
        out.push(format!("Mode: {} -> {}", a.mode(id).label(), b.mode(id).label()));
    }
    for t in opensidian_mcp_core::policy::TOOLS.iter() {
        let (oa, ob) = (!va.tools_off.iter().any(|o| o == t.name), !vb.tools_off.iter().any(|o| o == t.name));
        if oa != ob {
            out.push(format!("Tool {}: {} -> {}", t.name, on_off(oa), on_off(ob)));
        }
    }
    if va.commands != vb.commands {
        out.push(format!("Commands agents may run: {} -> {}", listed(&va.commands), listed(&vb.commands)));
    }
    if va.include != vb.include {
        out.push(format!("Only these folders (none = all): {} -> {}", listed(&va.include), listed(&vb.include)));
    }
    if va.exclude != vb.exclude {
        out.push(format!("Never these folders: {} -> {}", listed(&va.exclude), listed(&vb.exclude)));
    }
    if va.ask_deny != vb.ask_deny {
        out.push(format!("Never ask about: {} -> {}", listed(&va.ask_deny), listed(&vb.ask_deny)));
    }
    let (ta, tb) = (&va.tcp, &vb.tcp);
    if ta.on != tb.on {
        out.push(format!("TCP port: {} -> {} (address {:?} port {})", on_off(ta.on), on_off(tb.on), tb.bind, port_words(tb.port)));
    }
    if ta.port != tb.port {
        out.push(format!("TCP port number: {} -> {}", port_words(ta.port), port_words(tb.port)));
    }
    if ta.bind != tb.bind || ta.network != tb.network {
        let reach = |n: bool| if n { "reachable from the network" } else { "this computer only" };
        out.push(format!("TCP address: {:?} -> {:?} ({})", ta.bind, tb.bind, reach(tb.network)));
    }
    if ta.token != tb.token {
        out.push(
            "TCP access token: replaced by a new one (the old one stops working at once; the new one is never shown in the page)"
                .into(),
        );
    }
    if ta.hosts != tb.hosts {
        out.push(format!("Extra host names: {} -> {}", listed(&ta.hosts), listed(&tb.hosts)));
    }
    if ta.origins != tb.origins {
        out.push(format!("Web origins: {} -> {}", listed(&ta.origins), listed(&tb.origins)));
    }
    out
}

/// most changes in one page request (one Save of Settings' Advanced section)
pub const BATCH_MAX: usize = 16;

/// THE gate of agent_set, before anything is asked: refuse a change a page may not make,
/// validate every change, refuse a port another vault uses, and work the batch through in
/// memory, one change after the other, so the question shows the cumulative before -> after.
/// Ok(None) = nothing would change (nothing to ask, nothing to write); Ok(Some((changes,
/// question))) = ask that ONE question, write the changes only on its Allow.
pub fn page_question(
    stored: &Access,
    changes: Vec<Change>,
    vault_path: &str,
    vault_id: &str,
) -> Result<Option<(Vec<Change>, consent::Question)>, String> {
    if changes.len() > BATCH_MAX {
        return Err(format!("agent access: more than {BATCH_MAX} changes at once"));
    }
    let mut cur = stored.clone();
    let (mut lines, mut out, mut notes) = (Vec::new(), Vec::new(), consent::AgentNotes::default());
    for c in changes {
        if page_rule(&c) == PageRule::NotFromPage {
            return Err("agent access: this change is not made from a page".into());
        }
        let c = validate(c)?;
        if let Change::TcpPort { vault, port: Some(p) } = &c {
            if cur.port_owner(vault, *p).is_some() {
                return Err(format!("agent access: port {p} is already used by another vault"));
            }
        }
        notes.lowers |= needs_consent(&cur, &c);
        let next = step(&cur, &c);
        lines.extend(describe(&cur, &next, vault_id));
        cur = next;
        out.push(c);
    }
    if lines.is_empty() {
        return Ok(None);
    }
    let (was, now) = (stored.vault(vault_id).served, cur.vault(vault_id).served);
    if !was && now {
        notes.serving = Some(cur.mode(vault_id).as_str());
    }
    let t = cur.vault(vault_id).tcp;
    notes.network = t.on && t.network && lines.iter().any(|l| l.starts_with("TCP"));
    Ok(Some((out, consent::agent_change_question(vault_path, &lines, notes))))
}

/// page_question + the answer through `ask` (production: consent::ask_page_sync under the
/// page gate; nothing else answers it). Some(changes) = write them; None = nothing written.
pub fn set_batch_with(
    stored: &Access,
    changes: Vec<Change>,
    vault_path: &str,
    vault_id: &str,
    ask: impl FnOnce(consent::Kind, consent::Question) -> bool,
) -> Result<Option<Vec<Change>>, String> {
    Ok(match page_question(stored, changes, vault_path, vault_id)? {
        Some((out, q)) => ask(consent::Kind::Agent, q).then_some(out),
        None => None,
    })
}

/// one page change: set_batch_with of one
pub fn set_with(
    stored: &Access,
    c: Change,
    vault_path: &str,
    vault_id: &str,
    ask: impl FnOnce(consent::Kind, consent::Question) -> bool,
) -> Result<Option<Change>, String> {
    Ok(set_batch_with(stored, vec![c], vault_path, vault_id, ask)?.and_then(|v| v.into_iter().next()))
}

/// after a Cancel the page waits this long before it can ask again
pub const PAGE_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(10);
/// at most this many page questions a minute
pub const PAGE_PER_MINUTE: usize = 5;

/// the page's own limit on agent-access questions (not the shared consent queue): one open at
/// a time (a second request is refused, not queued), a cooldown after Cancel, a per-minute
/// cap. A page can only make a request; it cannot answer, skip or pre-approve one.
pub struct PageGate {
    open: bool,
    last_cancel: Option<std::time::Instant>,
    asked: std::collections::VecDeque<std::time::Instant>,
}

impl PageGate {
    pub const fn new() -> PageGate {
        PageGate { open: false, last_cancel: None, asked: std::collections::VecDeque::new() }
    }

    pub fn begin(&mut self, now: std::time::Instant) -> Result<(), String> {
        if self.open {
            return Err("EBUSY: an agent access question is already open; refused, nothing asked".into());
        }
        if let Some(c) = self.last_cancel {
            if now.saturating_duration_since(c) < PAGE_COOLDOWN {
                return Err(format!("EBUSY: agent access was just cancelled; ask again in {} s", PAGE_COOLDOWN.as_secs()));
            }
        }
        while self.asked.front().is_some_and(|t| now.saturating_duration_since(*t) >= std::time::Duration::from_secs(60)) {
            self.asked.pop_front();
        }
        if self.asked.len() >= PAGE_PER_MINUTE {
            return Err(format!("EBUSY: at most {PAGE_PER_MINUTE} agent access questions a minute; refused, nothing asked"));
        }
        self.open = true;
        self.asked.push_back(now);
        Ok(())
    }

    /// the question was answered (`allowed` = Allow; anything else starts the cooldown)
    pub fn end(&mut self, now: std::time::Instant, allowed: bool) {
        self.open = false;
        if !allowed {
            self.last_cancel = Some(now);
        }
    }

    /// nothing was asked after all (the request changed nothing): the place is given back
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn release(&mut self) {
        if self.open {
            self.open = false;
            self.asked.pop_back();
        }
    }
}

impl Default for PageGate {
    fn default() -> PageGate {
        PageGate::new()
    }
}

/// the one gate of every page request (agent_set, agent_token_show)
pub static PAGE_GATE: std::sync::Mutex<PageGate> = std::sync::Mutex::new(PageGate::new());

fn page_gate() -> std::sync::MutexGuard<'static, PageGate> {
    PAGE_GATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// a place at the page gate, held while the question is open; dropping it ends it (a Cancel
/// unless `allowed` was called, so a panic or an early return counts as Cancel)
pub struct PageTicket {
    allowed: bool,
}

impl PageTicket {
    pub fn take() -> Result<PageTicket, String> {
        page_gate().begin(std::time::Instant::now())?;
        Ok(PageTicket { allowed: false })
    }
    pub fn allowed(&mut self) {
        self.allowed = true;
    }
}

impl Drop for PageTicket {
    fn drop(&mut self) {
        page_gate().end(std::time::Instant::now(), self.allowed);
    }
}

/// the page's request, with the vault filled in by Rust: {"served":b} (this vault only; the
/// old master switch {"enabled":b} is refused) |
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
    // there is no master switch any more (#563): one page cannot switch every vault
    if v.get("enabled").is_some() {
        return Err("agent access: there is no switch for every vault; switch this vault with {\"served\": bool}".into());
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
    if v.get("askDeny").is_some() {
        return Ok(Change::AskDeny { vault, keys: list("askDeny")? });
    }
    if let Some(o) = v.get("access") {
        let (Some(read), Some(write)) = (o["read"].as_bool(), o["write"].as_bool()) else {
            return Err("agent access: access is {\"read\": bool, \"write\": bool}".into());
        };
        return Ok(Change::Access { vault, read, write });
    }
    Err("agent access: unknown change".into())
}

/// one page request: a single change (see change_from_page) or {"batch": [change, ...]} —
/// one Save of Settings' Advanced section, asked about as ONE question. At most BATCH_MAX,
/// not nested; the vault is the window's for every one of them.
pub fn changes_from_page(v: &Value, vault_id: &str) -> Result<Vec<Change>, String> {
    let Some(b) = v.get("batch") else {
        return Ok(vec![change_from_page(v, vault_id)?]);
    };
    let list = b.as_array().ok_or("agent access: batch must be a list")?;
    if list.len() > BATCH_MAX {
        return Err(format!("agent access: more than {BATCH_MAX} changes at once"));
    }
    list.iter()
        .map(|c| {
            if !c.is_object() || c.get("batch").is_some() {
                return Err("agent access: a batch holds single changes".to_string());
            }
            change_from_page(c, vault_id)
        })
        .collect()
}

fn need_str(n: opensidian_mcp_core::policy::Need) -> &'static str {
    use opensidian_mcp_core::policy::Need;
    match n {
        Need::Mode(m) => m.as_str(),
        Need::Allowlist => "allowlist",
        Need::Always => "always",
    }
}

/// the vault's TCP token for the NATIVE token window (agent_token_show), and only there: it
/// goes from here into a GTK dialog / the clipboard and is never returned to a page. `a` is
/// the window's view, so an entry made for another folder at the same path yields nothing.
pub fn native_token(a: &Access, vault_id: &str) -> Option<Secret> {
    let t = &a.vault(vault_id).tcp.token;
    (!t.is_empty()).then(|| t.clone())
}

/// what the Settings page shows for one vault. `a` is the window's view (Access::view of
/// its key). The token is never in it, only whether one is stored and when it was made: Show
/// and Copy happen in a native window (agent_token_show).
pub fn report(a: &Access, vault_id: &str) -> Value {
    let va = a.vault(vault_id);
    json!({
        "vault": vault_id,
        "served": va.served,
        // the mode in force (a missing or unknown stored value reads as the default, Suggest)
        "mode": a.mode(vault_id).as_str(),
        // the coarse switches (Read all / Write all), as read from the fields above
        "access": {"read": a.read_write(vault_id).0, "write": a.read_write(vault_id).1},
        "toolsOff": va.tools_off,
        "commands": va.commands,
        "include": va.include,
        "exclude": va.exclude,
        "askDeny": va.ask_deny,
        "tcp": {
            "on": va.tcp.on,
            "port": va.tcp.port,
            "bind": va.tcp.bind,
            "network": va.tcp.network,
            "tokenSet": !va.tcp.token.is_empty(),
            "tokenCreated": va.tcp.token_created,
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

/// whether the boot has something to MIGRATE: an agent key from before the marker. A config
/// with no agent key at all (a fresh one, or a VAULT_DIR / test boot) has no old master switch
/// and no entries, so there is nothing to store; writing the bare marker there would create
/// ~/.opensidian.json on a boot that must persist nothing (vaultarg, README §2). The first
/// real agent write still runs migrate() through apply(), so the marker lands then.
pub fn needs_migration(cfg: &Value) -> bool {
    let a = &cfg[KEY];
    a.is_object() && !per_vault_of(a)
}

/// MIGRATION (pure; see the header): a config from before the "perVault" marker gets each
/// entry's "served" as the old master switch rule read it (served_of), then the marker. The
/// old "enabled" key is left as it is (an older build reads enabled && served, which is never
/// more than what is stored here). A config with the marker is not touched, so this runs
/// once and a later write cannot re-read "enabled".
pub fn migrate(a: &mut Value) {
    if !a.is_object() || per_vault_of(a) {
        return;
    }
    let legacy = Some(a["enabled"].as_bool() == Some(true));
    if let Some(vs) = a["vaults"].as_object_mut() {
        for r in vs.values_mut().filter(|r| r.is_object()) {
            let s = served_of(r, legacy);
            r["served"] = json!(s);
        }
    }
    a["perVault"] = json!(true);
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
    migrate(a);
    match c {
        // the migration above is all it does
        Change::Migrate => {}
        // this vault only: no other vault, and the old master key stays as it is
        Change::Served { vault, on } => vault_rec(a, &vault)["served"] = json!(on),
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
                // an old entry: it keeps its settings (and the "served" migrated above)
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
        Change::TcpToken { vault, token } => {
            let t = tcp_rec(vault_rec(a, &vault));
            t["token"] = json!(token.expose());
            t["tokenCreated"] = json!(now_ms());
        }
        Change::Access { vault, read, write } => {
            let r = vault_rec(a, &vault);
            r["served"] = json!(read);
            if read {
                let mode = if write { Mode::Edit } else { Mode::Read };
                r["mode"] = json!(mode.as_str());
                let mut off: BTreeSet<String> = str_list(&r["toolsOff"]).into_iter().collect();
                for t in opensidian_mcp_core::policy::TOOLS.iter().filter(|t| reading_tool(t) || (write && writing_tool(t))) {
                    off.remove(t.name);
                }
                r["toolsOff"] = json!(off.into_iter().collect::<Vec<_>>());
            }
        }
        Change::TcpAllow { vault, hosts, origins } => {
            let t = tcp_rec(vault_rec(a, &vault));
            t["hosts"] = json!(hosts);
            t["origins"] = json!(origins);
        }
        Change::AskDeny { vault, keys } => vault_rec(a, &vault)["askDeny"] = json!(keys),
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
        assert!(!a.any_served());
        assert_eq!(a.mode(V), Mode::Suggest);
        let p = a.policy(V);
        assert!(p.command_allowlist.is_empty() && p.include.is_empty() && p.exclude.is_empty());
        assert_eq!(p.allowed_tools().len(), 20, "Suggest mode lists 20 tools");
        // the Settings page reads the mode in force, never an empty stored value
        assert_eq!(report(&a, V)["mode"], "suggest");
        assert_eq!(report(&a, V)["tools"].as_array().map(Vec::len), Some(opensidian_mcp_core::policy::TOOLS.len()));
        // malformed values read as the defaults
        let a = Access::from_cfg(&json!({KEY: {"enabled": "yes", "vaults": {V: {"mode": "root", "commands": ["rm"], "toolsOff": ["nope"]}}}}));
        assert!(!a.any_served());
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
            Op::Agent(Change::Served { vault: V.into(), on: true }),
            Op::Agent(Change::Mode { vault: V.into(), mode: "edit".into() }),
            Op::Agent(Change::Tool { vault: V.into(), tool: "ui_show".into(), on: false }),
            Op::Agent(Change::Commands { vault: V.into(), ids: vec!["graph:open".into()] }),
            Op::Agent(Change::Folders { vault: V.into(), include: vec!["Projects".into()], exclude: vec!["Projects/private/".into()] }),
        ];
        update_in(&locks, &cfg, &ops).unwrap();
        let v = read_value_in(&locks, &cfg);
        let a = Access::from_cfg(&v);
        assert!(a.vault(V).served && a.per_vault);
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
                Op::Set(KEY.into(), json!({"perVault": true, "vaults": {V: {"served": true}}})),
                Op::SetIn(KEY.into(), "vaults".into(), json!({V: {"served": true}})),
                Op::MergeIn(KEY.into(), "vaults".into(), json!({V: {"mode": "edit"}})),
                Op::InsertIn(KEY.into(), "perVault".into(), json!(true)),
            ],
        );
        assert!(!Access::from_cfg(&v).any_served());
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
        // this vault switched on (its own switch; there is no master switch)
        let on = Access::from_cfg(&json!({KEY: {"perVault": true, "vaults": {V: {"served": true}}}}));
        let ans = |stored: &Access, c: Change, yes: bool| set_with(stored, c, "/v", V, move |_, _| yes);
        let (en, dis) = (Change::Served { vault: V.into(), on: true }, Change::Served { vault: V.into(), on: false });
        // enabling lowers a protection; without the Allow answer nothing is written
        assert!(needs_consent(&off, &en));
        assert_eq!(ans(&off, en.clone(), false), Ok(None));
        assert_eq!(ans(&off, en.clone(), true), Ok(Some(en)));
        // disabling lowers nothing, and is asked about all the same (every page change is)
        assert!(!needs_consent(&on, &dis));
        assert_eq!(ans(&on, dis.clone(), false), Ok(None));
        assert_eq!(ans(&on, dis.clone(), true), Ok(Some(dis)));
        // raising the mode (Suggest default -> Edit, Read -> Suggest) lowers a protection
        let raise = Change::Mode { vault: V.into(), mode: "edit".into() };
        assert!(needs_consent(&on, &raise));
        assert_eq!(ans(&on, raise.clone(), false), Ok(None));
        assert_eq!(ans(&on, raise.clone(), true), Ok(Some(raise)));
        let mut read = on.clone();
        read.vaults.insert(V.into(), VaultAccess { mode: "read".into(), ..Default::default() });
        assert!(needs_consent(&read, &Change::Mode { vault: V.into(), mode: "suggest".into() }));
        // lowering and same-mode lower nothing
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
        assert!(acc.served(&a));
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
        // B switched off is that vault only; switching A on again does not bring B back
        let both = write(
            "iso4",
            json!({}),
            &[
                Change::Bind { vault: W.into(), folder: FB.into() },
                Change::Served { vault: W.into(), on: true },
                on_a[0].clone(),
                on_a[1].clone(),
                Change::Served { vault: W.into(), on: false },
                on_a[1].clone(),
            ],
        );
        assert!(both.served(&a));
        assert!(!both.served(&b), "B's own switch turned it off; only B's own switch turns it on");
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
        let frozen = write("legacy-off2", json!({KEY: {"enabled": false, "vaults": {V: {}}}}), &[Change::Served { vault: W.into(), on: true }]);
        assert!(!frozen.vault(V).served, "an old entry keeps the state it had when another vault is switched on");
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
        assert!(require_identity(&none, &Change::Migrate).is_ok());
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
        // another vault on but this vault off still asks
        assert!(needs_consent(&Access::from_cfg(&json!({KEY: {"perVault": true, "vaults": {W: {"served": true}}}})), &on));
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
        // the token goes only into the native token window (native_token), for this folder only;
        // it is never in the page report
        assert_eq!(native_token(&acc.view(&key(V, Some(FA))), V), Some(t1.clone()));
        assert_eq!(native_token(&acc.view(&key(V, Some(FB))), V), None, "another folder at the path has no token");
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

    // ---- #563: the per-vault switch and the migration from the old master switch ----

    #[test]
    fn agent_migration_rule_never_widens() {
        // (old master switch, stored entry) -> served after the migration
        let rows = [
            (true, json!({"folder": FA, "served": true}), true),
            (true, json!({"folder": FA, "served": false}), false),
            (true, json!({"folder": FA}), false),
            (true, json!({"mode": "edit"}), true),
            (false, json!({"folder": FA, "served": true}), false),
            (false, json!({"mode": "edit"}), false),
            (true, json!("junk"), false),
        ];
        for (enabled, entry, want) in rows {
            assert_eq!(served_of(&entry, Some(enabled)), want, "enabled={enabled} {entry}");
            // never more than the old rule gave
            let mut a = json!({"enabled": enabled, "vaults": {V: entry.clone()}});
            migrate(&mut a);
            assert_eq!(a["perVault"], json!(true));
            assert_eq!(a["enabled"], json!(enabled), "the old key is left as it was");
            if entry.is_object() {
                assert_eq!(a["vaults"][V]["served"], json!(want), "enabled={enabled} {entry}");
            } else {
                assert_eq!(a["vaults"][V], entry, "a malformed entry is left alone (read as off)");
            }
            // after the marker only the vault's own value counts: migrating again changes nothing
            let again = a.clone();
            migrate(&mut a);
            assert_eq!(a, again, "runs once");
        }
        // with the marker: own "served" only, a missing one is off
        assert!(served_of(&json!({"folder": FA, "served": true}), None));
        assert!(!served_of(&json!({"mode": "edit"}), None));
    }

    #[test]
    fn agent_boot_migration_only_when_an_old_agent_key_exists() {
        // fresh config / VAULT_DIR boot: no agent key -> nothing to migrate, nothing written
        assert!(!needs_migration(&json!({})));
        assert!(!needs_migration(&json!({"last": "/v", "list": ["/v"]})));
        assert!(!needs_migration(&json!({KEY: null})));
        assert!(!needs_migration(&json!({KEY: 3})));
        // and reading it serves nothing: the skipped write changes no answer
        assert!(!Access::from_cfg(&json!({})).any_served());
        // a config from before #563 (old master switch or entries, no marker) is migrated
        assert!(needs_migration(&json!({KEY: {"enabled": true}})));
        assert!(needs_migration(&json!({KEY: {"vaults": {V: {"folder": FA, "served": true}}}})));
        assert!(needs_migration(&json!({KEY: {}})));
        // with the marker: never again
        assert!(!needs_migration(&json!({KEY: {"perVault": true, "enabled": true}})));
        // the first real agent write on a fresh config still stores the marker (apply -> migrate)
        let acc = write("fresh-first-write", json!({}), &[Change::Served { vault: V.into(), on: false }]);
        assert!(acc.per_vault);
    }

    #[test]
    fn agent_migrate_change_is_stored_once_at_boot() {
        let old = json!({KEY: {"enabled": true, "vaults": {V: {"folder": FA, "served": true}, W: {"folder": FB}}}});
        let before = Access::from_cfg(&old);
        assert!(!before.per_vault, "a config from before #563 needs the migration");
        let acc = write("migrate", old, &[Change::Migrate]);
        assert!(acc.per_vault);
        assert!(acc.served(&key(V, Some(FA))) && !acc.served(&key(W, Some(FB))));
        assert_eq!(acc.vaults, before.vaults, "the migration changes what is stored, not what is served");
        // it is Rust's own bookkeeping: a page cannot send it, and it needs no question
        assert_eq!(page_rule(&Change::Migrate), PageRule::NotFromPage);
        assert!(!needs_consent(&before, &Change::Migrate));
        assert!(set_with(&before, Change::Migrate, "/v", V, |_, _| panic!("never asked")).is_err());
        // the bridge's early answer without a vault: any vault on
        assert!(acc.any_served() && !Access::default().any_served());
    }

    #[test]
    fn agent_served_question_names_this_vault_only() {
        let off = Access::from_cfg(&json!({KEY: {"perVault": true, "vaults": {W: {"folder": FB, "served": true}}}}));
        let mut body = String::new();
        let _ = set_with(&off, Change::Served { vault: V.into(), on: true }, "/my/vault A", V, |_, q| {
            body = q.body().to_string();
            false
        });
        assert!(body.contains("/my/vault A") && body.contains("This vault served to agents: no -> yes"), "{body}");
        assert!(!body.contains("every vault"), "no line about every vault: {body}");
    }
}
