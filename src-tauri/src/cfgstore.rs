// SPDX-License-Identifier: GPL-3.0-or-later
/* vaultbleed C — ~/.opensidian.json IS SHARED BY N PROCESSES NOW.
   One vault per process means two windows = two writers of the per-user config
   (recent vaults, last vault, theme, zoom, hotkeys, window geometry, ...). The
   old pattern, `v = read(); v[k] = x; fs::write(path, v)`, loses updates in
   both of the ways that matter:
     * read-modify-write race: A reads, B reads, A writes, B writes -> A's key
       (e.g. A's vault in the recent list) is gone;
     * torn file: fs::write truncates then writes, so a reader in between
       parses "" or half a JSON, falls back to {}, and its next write turns
       every key the user had into nothing.
   Fix, all of it here (main.rs only says WHICH key changes, as an Op):
     1. ONE exclusive flock(2) per update, on a lock file keyed by the canonical
        config path in vaultlock's lock dir (same dir as the vault locks, so it
        is writable under landlock and shared across flatpak instances). NOT a
        lock on the config file itself: step 3 replaces that inode, and a lock
        on a replaced inode excludes nobody.
     2. under the lock: re-read the file and apply the Ops to what is on disk
        NOW (merge), never to a copy read earlier. PushRecent merges into the
        current list, so two windows each adding a vault keep both.
     3. write <dir>/.<name>.tmp.<pid>, fsync, rename(2) over the config, fsync
        the dir. A reader sees the old file or the new one, never a torn one.
        A symlinked config (dotfile managers) is resolved first and the temp is
        made next to the TARGET, so the link survives and the rename stays on
        one filesystem.
     4. if the rename is refused (a landlock-confined process may write the
        config file but not create files in $HOME: EACCES/EPERM/EXDEV), fall
        back to an in-place write of the same merged bytes, still under the
        lock — no lost update, but not crash-atomic. Readers take the SHARED
        lock (read_value), so they never see that write half done.
   Ops are data (serde), not closures, on purpose: item D moves config writes of
   a confined process to its unconfined helper, which receives exactly these. */
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// MRU cap of the recent-vaults list. #577: 8 -> 32 — the intro screen lists the recent vaults
/// in a card that scrolls and filters (search), so a long list is usable now (mock: 12)
pub const RECENT_MAX: usize = 32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Op {
    /// set a top-level key
    Set(String, Value),
    /// "last" = path, and path moved to the front of "list" (dedup, capped)
    PushRecent(String),
    /// #577 "Remove from List": the entry leaves "list" (and "last" if it named it). The
    /// folder is never touched; nothing else in the config changes.
    ForgetRecent(String),
    /// #577 "Rename...": the vault folder was renamed on disk (rename_vault) — its recent-list
    /// entry and "last" are replaced IN PLACE, and the machine-scoped records keyed by its path
    /// ("windows" rect, "vault_ids" id) move to the new path. The security records (trust,
    /// spawn grants, plugin pins, agent access) are NOT moved: they are written by their own
    /// Ops only, so the renamed vault asks again (fail closed).
    RenameRecent { from: String, to: String },
    /// winsize: v[key][subkey] gets the FIELDS of the object (it must be one);
    /// every other field of that record, every other subkey and every other key
    /// stay as they are on disk. Two windows on two vaults never drop each
    /// other's records, and keys we do not write (stock's devTools/zoom) survive.
    MergeIn(String, String, Value),
    /// treefold: set ONE key inside the object at top-level `parent` (created if
    /// absent or not an object); every other key in it round-trips. Two vault
    /// windows writing their own "<vaultId>-..." keys never clobber each other.
    SetIn(String, String, Value),
    /// treefold: like SetIn, but only if `parent.key` is absent — first writer
    /// wins (vault_ids: two windows minting an id for one fresh vault agree).
    InsertIn(String, String, Value),
    /// android-p3a M1.4 (phone vault manager): drop `path` from "list" ("last" is left alone: the open vault is
    /// never forgotten, mobilefs refuses it before this op is built)
    ListRemove(String),
    /// android-p3a M1.4: `from` renamed on disk to `to`: replaced in place in "list" (and in "last" if it was it)
    ListRename(String, String),
    /// #74: remember one "Always allow this program" (spawn_allow::apply_add). Sent ONLY by
    /// the grant closure desk_proc_spawn hands to consent::ask, which runs it after the user
    /// pressed Always in the native dialog; no tauri command builds it.
    SpawnAllowAdd(crate::spawn_allow::Grant),
    /// #74: forget the grant for (vault, plugin, program) — Settings' Revoke
    SpawnAllowRevoke { vault: String, plugin: String, program: String },
    /// #144: one Settings › Security field (security.rs). Sent ONLY by security_set after
    /// security::validate (and, for a change that lowers protection, the native confirm);
    /// applied here only for a known field, so even a forged Op cannot write anything else.
    SecuritySet(String, bool),
    /// #294 F-58: raise "updateSeen" (updates::SEEN_KEY) to this version, never lower
    /// it (updates::apply_seen). Sent ONLY by updates::check_remembered (StateSeen).
    /// dev-red3: an UPDATE-STATE Op (is_update_state): applied only to the update state file
    /// (apply_state, updates::state_path), never to ~/.opensidian.json (apply refuses it).
    UpdateSeen(String),
    /// goal update-check: claim the automatic check slot, "updateAutoLast" = {"t": unix seconds,
    /// "id": claimant}. Sent ONLY by updates::claim_state (it reads the key back: the last writer
    /// goes on) and by updates::migrate. Update-state Op, like UpdateSeen.
    UpdateAutoClaim(u64, String),
    /// goal update-check: raise "updateDismissed" (updates::DISMISSED_KEY), never lower it
    /// (updates::apply_dismissed). Sent ONLY by updates::update_dismiss and updates::migrate.
    /// Update-state Op, like UpdateSeen.
    UpdateDismissed(String),
    /// dev-red3: drop the update bookkeeping keys (SEEN_KEY, AUTO_LAST_KEY, DISMISSED_KEY) that a
    /// build before dev-red3 kept in ~/.opensidian.json. Sent ONLY by updates::migrate, AFTER their
    /// values are in the update state file. A config Op: it removes those keys, writes nothing.
    UpdateForget,
    /// #295: Settings › Security › Microphone ("ask" | "always" | "off"). Sent ONLY by security_mic_set
    /// after security::mic_validate (and, for a weakening change — off -> ask, off / ask -> always —
    /// the native confirm); applied here only for a
    /// valid value, so even a forged Op cannot write anything else under the key.
    SecurityMic(String),
    /// devaccess: one Settings › Security › Device access row (security::DEV_ROWS: camera, location,
    /// notifications, pointerLock) = "ask" | "always" | "off". Sent ONLY by security_dev_set after
    /// security::dev_validate (and, for a weakening change, the native confirm); applied here only
    /// for a known row and a valid value, so even a forged Op cannot write anything else.
    SecurityDev(String, String),
    /// #251: pin what the user allowed for one plugin of one vault (plugin_pins::apply_set). Sent
    /// ONLY by store_install (the bytes it fetched and wrote) and by plugins_pin_ack after the
    /// Allow answer of its native dialog (the bytes it measured and showed).
    PluginPinSet { vault: String, plugin: String, pin: crate::plugin_pins::Pin },
    /// #251: forget one plugin's pin (store_uninstall)
    PluginPinDrop { vault: String, plugin: String },
    /// Agent access (MCP): one validated change of the "agentAccess" key (mcp::cfg). Sent ONLY
    /// by agent_set, after the Allow of the native Agent dialog (mcp::cfg::page_question: every
    /// page change asks); re-validated in mcp::cfg::apply, so a forged Op writes nothing else.
    Agent(crate::mcp::cfg::Change),
    /// agent-core: one validated change of the "agentChat" key (agentchat::cfg). Sent ONLY by the
    /// agentchat commands (Settings › Agent, after their native confirm where one is due) and by
    /// the chat's "Always allow" after its native confirm; re-validated in agentchat::cfg::apply.
    AgentChat(crate::agentchat::cfg::Change),
}

/// MRU push: dedup, newest first, capped — pure for testability
/// the strings of a JSON array (anything else = empty)
fn str_list(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

/// #577: one recent-list entry, as the screen shows it or as an older Windows build recorded it
/// (the verbatim `\\?\D:\notes` form of `D:\notes`, main.rs shown_vault_path)
fn same_entry(x: &str, p: &str) -> bool {
    x == p || x.strip_prefix(r"\\?\") == Some(p)
}

pub fn push_recent(mut list: Vec<String>, path: &str) -> Vec<String> {
    list.retain(|x| x != path);
    list.insert(0, path.to_string());
    list.truncate(RECENT_MAX);
    list
}

/* dev-red3: the update check's bookkeeping (the 24 h throttle claim, the dismissed version, the
   highest verified version) is NOT a user setting and does not live in ~/.opensidian.json. That
   file is the user's settings; the automatic check runs on every start, and a config that changes
   by itself a few seconds after start (a) is churn in a file people keep in dotfile repos and (b)
   broke every "this did not touch the config" proof (harness agentdeny / agentconsent: the
   consent Cancel / Deny paths must leave it byte-identical). These Ops go to the update state
   file (updates::state_path, next to the config) through apply_state; apply (the config) refuses
   them, so no caller — nor a forged Op from a confined window — can put them back there. */
/// the Ops that belong to the update state file, not to the config
pub fn is_update_state(op: &Op) -> bool {
    matches!(op, Op::UpdateSeen(_) | Op::UpdateAutoClaim(..) | Op::UpdateDismissed(_))
}

/// the update state file's apply: ONLY the update-state Ops; anything else is refused
pub fn apply_state(v: &mut Value, ops: &[Op]) {
    if !v.is_object() {
        *v = serde_json::json!({});
    }
    for op in ops {
        match op {
            Op::UpdateSeen(ver) => crate::updates::apply_seen(v, ver),
            Op::UpdateAutoClaim(t, id) => v[crate::updates::AUTO_LAST_KEY] = serde_json::json!({"t": t, "id": id}),
            Op::UpdateDismissed(ver) => crate::updates::apply_dismissed(v, ver),
            other => eprintln!("[updstate] refused {other:?}"),
        }
    }
}

pub fn apply(v: &mut Value, ops: &[Op]) {
    if !v.is_object() {
        *v = serde_json::json!({});
    }
    for op in ops {
        match op {
            Op::UpdateSeen(_) | Op::UpdateAutoClaim(..) | Op::UpdateDismissed(_) => eprintln!("[cfg] refused {op:?}: update bookkeeping lives in the update state file"),
            Op::UpdateForget => {
                if let Some(o) = v.as_object_mut() {
                    for k in [crate::updates::SEEN_KEY, crate::updates::AUTO_LAST_KEY, crate::updates::DISMISSED_KEY] {
                        o.remove(k);
                    }
                }
            }
            // #74: the grants are written by their own Ops only — a generic write naming the
            // key (Set / SetIn / MergeIn / InsertIn) can neither add nor wipe one
            Op::Set(k, _) | Op::MergeIn(k, _, _) | Op::SetIn(k, _, _) | Op::InsertIn(k, _, _) if k == crate::spawn_allow::KEY || k == crate::security::KEY || k == crate::plugin_pins::KEY || k == crate::mcp::cfg::KEY || k == crate::agentchat::cfg::KEY => {
                eprintln!("[cfg] refused a generic write of {k}");
            }
            Op::Set(k, _) | Op::MergeIn(k, _, _) | Op::SetIn(k, _, _) | Op::InsertIn(k, _, _) if k == crate::updates::SEEN_KEY || k == crate::updates::AUTO_LAST_KEY || k == crate::updates::DISMISSED_KEY => {
                eprintln!("[cfg] refused a generic write of {k}");
            }
            Op::Agent(c) => crate::mcp::cfg::apply(v, c),
            Op::AgentChat(c) => crate::agentchat::cfg::apply(v, c),
            Op::SpawnAllowAdd(g) => crate::spawn_allow::apply_add(v, g),
            Op::SpawnAllowRevoke { vault, plugin, program } => crate::spawn_allow::apply_revoke(v, vault, plugin, program),
            Op::PluginPinSet { vault, plugin, pin } => crate::plugin_pins::apply_set(v, vault, plugin, pin),
            Op::PluginPinDrop { vault, plugin } => crate::plugin_pins::apply_drop(v, vault, plugin),
            Op::SecuritySet(f, on) => match crate::security::validate(f, *on) {
                Ok((f, on)) => {
                    if !v[crate::security::KEY].is_object() {
                        v[crate::security::KEY] = serde_json::json!({});
                    }
                    v[crate::security::KEY][f] = serde_json::json!(on);
                }
                Err(e) => eprintln!("[cfg] refused: {e}"),
            },
            Op::SecurityMic(m) => match crate::security::mic_validate(m) {
                Ok(m) => {
                    if !v[crate::security::KEY].is_object() {
                        v[crate::security::KEY] = serde_json::json!({});
                    }
                    v[crate::security::KEY][crate::security::MIC_FIELD] = serde_json::json!(m.as_str());
                }
                Err(e) => eprintln!("[cfg] refused: {e}"),
            },
            Op::SecurityDev(f, m) => match crate::security::dev_validate(f, m) {
                Ok((f, m)) => {
                    if !v[crate::security::KEY].is_object() {
                        v[crate::security::KEY] = serde_json::json!({});
                    }
                    v[crate::security::KEY][f] = serde_json::json!(m.as_str());
                }
                Err(e) => eprintln!("[cfg] refused: {e}"),
            },
            Op::Set(k, x) => v[k.as_str()] = x.clone(),
            Op::PushRecent(p) => {
                let list = v["list"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                v["last"] = serde_json::json!(p);
                v["list"] = serde_json::json!(push_recent(list, p));
            }
            Op::ForgetRecent(p) => {
                let list: Vec<String> = str_list(&v["list"]).into_iter().filter(|x| !same_entry(x, p)).collect();
                v["list"] = serde_json::json!(list);
                if v["last"].as_str().is_some_and(|l| same_entry(l, p)) {
                    if let Some(o) = v.as_object_mut() {
                        o.remove("last");
                    }
                }
            }
            Op::RenameRecent { from, to } => {
                let mut list: Vec<String> = Vec::new();
                for x in str_list(&v["list"]) {
                    let y = if same_entry(&x, from) { to.clone() } else { x };
                    if !list.contains(&y) {
                        list.push(y);
                    }
                }
                v["list"] = serde_json::json!(list);
                if v["last"].as_str().is_some_and(|l| same_entry(l, from)) {
                    v["last"] = serde_json::json!(to);
                }
                for k in [crate::winsize::KEY, "vault_ids"] {
                    if let Some(o) = v[k].as_object_mut() {
                        if !o.contains_key(to.as_str()) {
                            if let Some(rec) = o.remove(from.as_str()) {
                                o.insert(to.clone(), rec);
                            }
                        }
                    }
                }
            }
            Op::MergeIn(k, sub, obj) => {
                if !v[k.as_str()].is_object() {
                    v[k.as_str()] = serde_json::json!({});
                }
                let rec = &mut v[k.as_str()][sub.as_str()];
                if !rec.is_object() {
                    *rec = serde_json::json!({});
                }
                if let (Some(dst), Some(src)) = (rec.as_object_mut(), obj.as_object()) {
                    for (f, x) in src {
                        dst.insert(f.clone(), x.clone());
                    }
                }
            }
            Op::ListRemove(p) | Op::ListRename(p, _) => {
                let to = if let Op::ListRename(_, t) = op { Some(t) } else { None };
                let list: Vec<String> = v["list"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                let list: Vec<String> = match to {
                    Some(t) => list.into_iter().map(|x| if x == *p { t.clone() } else { x }).collect(),
                    None => list.into_iter().filter(|x| x != p).collect(),
                };
                v["list"] = serde_json::json!(list);
                let was_last = v["last"].as_str() == Some(p.as_str());
                if let (Some(t), true) = (to, was_last) {
                    v["last"] = serde_json::json!(t);
                }
            }
            Op::SetIn(p, k, x) | Op::InsertIn(p, k, x) => {
                if !v[p.as_str()].is_object() {
                    v[p.as_str()] = serde_json::json!({});
                }
                let o = v[p.as_str()].as_object_mut().expect("object");
                if matches!(op, Op::SetIn(..)) {
                    o.insert(k.clone(), x.clone());
                } else if matches!(o.get(k.as_str()), None | Some(Value::Null)) {
                    // a null left by a hand edit counts as absent
                    o.insert(k.clone(), x.clone());
                }
            }
        }
    }
}

/// the file the bytes really live in (a symlinked config is followed)
fn target(cfg: &Path) -> PathBuf {
    let t = fs::canonicalize(cfg).unwrap_or_else(|_| cfg.to_path_buf());
    // Windows: canonicalize adds the `\\?\` prefix only once the file EXISTS, so the lock file's name
    // (hashed from this path) would differ between the first writer and every later one and they would
    // not exclude each other. One spelling: the plain form, whether or not the file is there yet.
    #[cfg(windows)]
    {
        let s = t.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            if !rest.starts_with(r"UNC\") {
                return PathBuf::from(rest.to_string());
            }
        }
    }
    t
}

/// lock file for the config at `cfg`, inside `lock_dir`
pub fn lock_file(lock_dir: &Path, cfg: &Path) -> PathBuf {
    let t = target(cfg);
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in t.as_os_str().as_encoded_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    lock_dir.join(format!("cfg-{h:016x}.lock"))
}

fn open_lock(lock_dir: &Path, cfg: &Path) -> std::io::Result<File> {
    fs::create_dir_all(lock_dir)?;
    OpenOptions::new().read(true).write(true).create(true).truncate(false).open(lock_file(lock_dir, cfg))
}

fn parse(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or_else(|_| serde_json::json!({}))
}

/// the whole config, read under the SHARED lock (never a half-written file).
/// No lock dir reachable -> unlocked read, as before.
pub fn read_value_in(lock_dir: &Path, cfg: &Path) -> Value {
    let _g = open_lock(lock_dir, cfg).ok().filter(|f| f.lock_shared().is_ok());
    fs::read_to_string(cfg).map(|s| parse(&s)).unwrap_or_else(|_| serde_json::json!({}))
}

/// How the bytes landed (tests and the log want to know which path ran).
#[derive(Debug, PartialEq)]
pub enum Wrote {
    Renamed,
    InPlace,
}

/// Whether a refused create/rename should fall back to the in-place write.
/// unix: EPERM, EACCES, EXDEV (the sandbox refused the create/rename, not the write).
/// Windows (09-F7): the same numbers mean ERROR_INVALID_FUNCTION / ERROR_INVALID_DATA /
/// ERROR_NO_MORE_FILES there, so map the Windows codes instead: ERROR_ACCESS_DENIED (5),
/// ERROR_SHARING_VIOLATION (32), ERROR_NOT_SAME_DEVICE (17).
fn wants_in_place(code: Option<i32>) -> bool {
    #[cfg(windows)]
    let codes = matches!(code, Some(5 | 32 | 17));
    #[cfg(not(windows))]
    let codes = matches!(code, Some(1 | 13 | 18));
    codes
}

/// unix: rename(2), unchanged.
#[cfg(not(windows))]
fn replace(tmp: &Path, t: &Path) -> std::io::Result<()> {
    fs::rename(tmp, t)
}

/// Windows (09-F7): MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH) so the replace is on disk
/// before the lock is released (a revoke must not roll back on power loss), retried a few
/// times on ERROR_ACCESS_DENIED / ERROR_SHARING_VIOLATION: an AV scanner, backup or sync
/// client holding the config open without FILE_SHARE_DELETE makes the replace fail briefly.
#[cfg(windows)]
fn replace(tmp: &Path, t: &Path) -> std::io::Result<()> {
    replace_retrying(tmp, t, 10, std::time::Duration::from_millis(50))
}

#[cfg(windows)]
fn replace_retrying(tmp: &Path, t: &Path, tries: u32, gap: std::time::Duration) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (from_w, to_w) = (wide(tmp), wide(t));
    let mut n = 0;
    loop {
        let ok = unsafe { MoveFileExW(from_w.as_ptr(), to_w.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) };
        if ok != 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        n += 1;
        if n >= tries || !matches!(e.raw_os_error(), Some(5 | 32)) {
            return Err(e);
        }
        std::thread::sleep(gap);
    }
}

fn write_renamed(t: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = t.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = t.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.tmp.{}", std::process::id()));
    let r = (|| {
        // #251: the config holds the trust flags, spawn grants and plugin pins: owner-only (0600)
        // (Windows: no mode bits; the file stays under the user profile's own ACL)
        let mut o = OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        o.mode(0o600);
        let mut f = o.open(&tmp)?;
        #[cfg(unix)]
        f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        replace(&tmp, t)?;
        // fsync the directory so the rename is durable; Windows cannot open a directory as a File
        // (ERROR_ACCESS_DENIED) and NTFS journals the rename itself
        #[cfg(unix)]
        File::open(dir).and_then(|d| d.sync_all())?;
        #[cfg(not(unix))]
        let _ = dir;
        Ok(())
    })();
    if r.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    r
}

fn write_in_place(t: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut o = OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    o.mode(0o600);
    let mut f = o.open(t)?;
    // #288 review: an existing 0644 config would keep its mode here; trust flags, spawn
    // grants and plugin pins are owner-only on this path too (best effort: a refused
    // chmod must not lose the write)
    #[cfg(unix)]
    if let Err(e) = f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600)) {
        eprintln!("[cfg] chmod 0600 {}: {e}", t.display());
    }
    f.write_all(bytes)?;
    f.sync_all()
}

/// read-modify-write `cfg` under the exclusive lock in `lock_dir`
pub fn update_in(lock_dir: &Path, cfg: &Path, ops: &[Op]) -> Result<Wrote, String> {
    update_with(lock_dir, cfg, ops, apply)
}

/// dev-red3: the same locked read-modify-write + atomic 0600 rename for the update state file
/// (updates::state_path), applied with apply_state: only the update-state Ops land there
pub fn update_state_in(lock_dir: &Path, state: &Path, ops: &[Op]) -> Result<Wrote, String> {
    update_with(lock_dir, state, ops, apply_state)
}

fn update_with(lock_dir: &Path, cfg: &Path, ops: &[Op], apply: fn(&mut Value, &[Op])) -> Result<Wrote, String> {
    let lf = open_lock(lock_dir, cfg).map_err(|e| format!("cfg lock {}: {e}", lock_dir.display()))?;
    lf.lock().map_err(|e| format!("cfg lock: {e}"))?;
    let t = target(cfg);
    let mut v = fs::read_to_string(&t).map(|s| parse(&s)).unwrap_or_else(|_| serde_json::json!({}));
    apply(&mut v, ops);
    let bytes = v.to_string().into_bytes();
    match write_renamed(&t, &bytes) {
        Ok(()) => Ok(Wrote::Renamed),
        // the create/rename was refused, not the write (see wants_in_place)
        Err(e) if wants_in_place(e.raw_os_error()) => {
            write_in_place(&t, &bytes).map(|_| Wrote::InPlace).map_err(|e2| format!("{}: {e2} (rename: {e})", t.display()))
        }
        Err(e) => Err(format!("{}: {e}", t.display())),
    } // lf dropped here -> unlock, after the bytes are on disk
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    /// #577 Remove from List: only that entry (and "last" if it named it) goes
    #[test]
    fn forget_recent_drops_the_entry_only() {
        let mut v = serde_json::json!({"last": "/v/b", "list": ["/v/a", "/v/b", "/v/c"], "windows": {"/v/b": {"w": 1}}, "theme": "dark"});
        apply(&mut v, &[Op::ForgetRecent("/v/b".into())]);
        assert_eq!(v, serde_json::json!({"list": ["/v/a", "/v/c"], "windows": {"/v/b": {"w": 1}}, "theme": "dark"}));
        apply(&mut v, &[Op::ForgetRecent("/v/zz".into())]);
        assert_eq!(v["list"], serde_json::json!(["/v/a", "/v/c"]));
        let mut w = serde_json::json!({"list": [r"\\?\D:\n", "/x"]});
        apply(&mut w, &[Op::ForgetRecent(r"D:\n".into())]);
        assert_eq!(w["list"], serde_json::json!(["/x"]));
    }

    /// #577 Rename: the entry is replaced in place; window rect + vault id follow; security
    /// records stay where they were (the renamed vault asks again)
    #[test]
    fn rename_recent_moves_entry_rect_and_id() {
        let mut v = serde_json::json!({
            "last": "/v/b", "list": ["/v/a", "/v/b", "/v/c"],
            "windows": {"/v/b": {"w": 1}}, "vault_ids": {"/v/b": "id-b"},
            "spawnAllow": {"/v/b": {"x": 1}}
        });
        apply(&mut v, &[Op::RenameRecent { from: "/v/b".into(), to: "/v/B2".into() }]);
        assert_eq!(v["list"], serde_json::json!(["/v/a", "/v/B2", "/v/c"]));
        assert_eq!(v["last"], "/v/B2");
        assert_eq!(v["windows"], serde_json::json!({"/v/B2": {"w": 1}}));
        assert_eq!(v["vault_ids"], serde_json::json!({"/v/B2": "id-b"}));
        assert_eq!(v[crate::spawn_allow::KEY], serde_json::json!({"/v/b": {"x": 1}}));
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cfgst-{tag}-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn cfgstore_update_merges_into_what_is_on_disk_and_keeps_other_keys() {
        let d = tmp("merge");
        let (cfg, locks) = (d.join(".opensidian.json"), d.join("locks"));
        fs::write(&cfg, r#"{"theme":"light","list":["/a"],"hotkeys":{"x":[]}}"#).unwrap();
        assert_eq!(update_in(&locks, &cfg, &[Op::PushRecent("/b".into())]), Ok(Wrote::Renamed));
        // another process changes the file between our updates: we must not clobber it
        let mut v = parse(&fs::read_to_string(&cfg).unwrap());
        v["zoom"] = serde_json::json!(1.0);
        fs::write(&cfg, v.to_string()).unwrap();
        update_in(&locks, &cfg, &[Op::Set("sidebar_w".into(), serde_json::json!(250))]).unwrap();
        let v = read_value_in(&locks, &cfg);
        assert_eq!(v["list"], serde_json::json!(["/b", "/a"]));
        assert_eq!(v["last"], "/b");
        assert_eq!((v["theme"].as_str(), v["zoom"].as_f64(), v["sidebar_w"].as_u64()), (Some("light"), Some(1.0), Some(250)));
        assert!(v["hotkeys"].is_object(), "{v}");
        let strays: Vec<_> = fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name()).filter(|n| n.to_string_lossy().contains(".tmp.")).collect();
        assert!(strays.is_empty(), "temp left behind: {strays:?}");
    }

    #[test]
    fn cfgstore_merge_in_keeps_unknown_fields_other_records_and_other_keys() {
        let d = tmp("mergein");
        let (cfg, locks) = (d.join(".opensidian.json"), d.join("locks"));
        fs::write(&cfg, r#"{"theme":"light","windows":{"/a":{"x":1,"y":2,"width":3,"height":4,"isMaximized":false,"devTools":true},"/b":{"x":9}}}"#).unwrap();
        let rec = serde_json::json!({"x":10,"y":20,"width":800,"height":600,"isMaximized":true});
        update_in(&locks, &cfg, &[Op::MergeIn("windows".into(), "/a".into(), rec)]).unwrap();
        let v = read_value_in(&locks, &cfg);
        assert_eq!(v["windows"]["/a"], serde_json::json!({"x":10,"y":20,"width":800,"height":600,"isMaximized":true,"devTools":true}), "{v}");
        assert_eq!(v["windows"]["/b"], serde_json::json!({"x":9}), "{v}");
        assert_eq!(v["theme"], "light");
        // a partial record (Wayland: no position) leaves the old x/y alone
        update_in(&locks, &cfg, &[Op::MergeIn("windows".into(), "/a".into(), serde_json::json!({"width":500}))]).unwrap();
        let v = read_value_in(&locks, &cfg);
        assert_eq!((v["windows"]["/a"]["x"].as_i64(), v["windows"]["/a"]["width"].as_i64()), (Some(10), Some(500)), "{v}");
    }

    #[test]
    fn cfgstore_merge_in_creates_key_and_record_and_replaces_non_objects() {
        let mut v = serde_json::json!({"windows":"garbage"});
        apply(&mut v, &[Op::MergeIn("windows".into(), "/a".into(), serde_json::json!({"width":5}))]);
        assert_eq!(v, serde_json::json!({"windows":{"/a":{"width":5}}}));
        let mut v = serde_json::json!({"windows":{"/a":7}});
        apply(&mut v, &[Op::MergeIn("windows".into(), "/a".into(), serde_json::json!({"width":5}))]);
        assert_eq!(v["windows"]["/a"], serde_json::json!({"width":5}));
        let mut v = serde_json::json!({});
        apply(&mut v, &[Op::MergeIn("windows".into(), "/b".into(), serde_json::json!({"x":1}))]);
        assert_eq!(v, serde_json::json!({"windows":{"/b":{"x":1}}}));
    }

    #[cfg(unix)]
    #[test]
    fn cfgstore_symlinked_config_stays_a_symlink() {
        let d = tmp("link");
        fs::create_dir_all(d.join("dotfiles")).unwrap();
        let real = d.join("dotfiles/opensidian.json");
        fs::write(&real, r#"{"theme":"dark"}"#).unwrap();
        let cfg = d.join(".opensidian.json");
        symlink(&real, &cfg).unwrap();
        update_in(&d.join("locks"), &cfg, &[Op::Set("zoom".into(), serde_json::json!(0.5))]).unwrap();
        assert!(fs::symlink_metadata(&cfg).unwrap().file_type().is_symlink(), "rename replaced the dotfile link");
        let v = parse(&fs::read_to_string(&real).unwrap());
        assert_eq!((v["theme"].as_str(), v["zoom"].as_f64()), (Some("dark"), Some(0.5)));
    }

    /// THE requirement: N concurrent writers, each adding its own recent vault
    /// and its own key, lose nothing. Threads use their own open file
    /// descriptions, so flock contends between them exactly as between
    /// processes; a real second process is exercised below.
    #[test]
    fn cfgstore_concurrent_writers_lose_no_entry() {
        let d = tmp("conc");
        let (cfg, locks) = (d.join(".opensidian.json"), d.join("locks"));
        fs::write(&cfg, r#"{"theme":"light"}"#).unwrap();
        const N: usize = RECENT_MAX; // every vault must still fit in the MRU
        const ROUNDS: usize = 25;
        let hs: Vec<_> = (0..N)
            .map(|i| {
                let (cfg, locks) = (cfg.clone(), locks.clone());
                std::thread::spawn(move || {
                    for r in 0..ROUNDS {
                        update_in(&locks, &cfg, &[Op::PushRecent(format!("/v{i}")), Op::Set(format!("k{i}"), serde_json::json!(r))]).unwrap();
                        // a concurrent READER must never see a torn file
                        let v = read_value_in(&locks, &cfg);
                        assert_eq!(v["theme"], "light", "reader saw a torn/empty config: {v}");
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        let v = read_value_in(&locks, &cfg);
        let mut list: Vec<String> = serde_json::from_value(v["list"].clone()).unwrap();
        list.sort();
        let mut want: Vec<String> = (0..N).map(|i| format!("/v{i}")).collect();
        want.sort();
        assert_eq!(list, want, "lost recent-vault entries: {v}");
        for i in 0..N {
            assert_eq!(v[format!("k{i}").as_str()].as_u64(), Some(ROUNDS as u64 - 1), "lost update of k{i}: {v}");
        }
    }

    /// cross-PROCESS: an outside process holds the cfg lock; our update must
    /// wait for it (not write around it) and then merge onto ITS write.
    #[test]
    #[cfg(target_os = "linux")] // the holder is flock(1) from util-linux
    fn cfgstore_update_waits_for_another_process_holding_the_lock() {
        let d = tmp("proc");
        let (cfg, locks) = (d.join(".opensidian.json"), d.join("locks"));
        fs::write(&cfg, "{}").unwrap();
        fs::create_dir_all(&locks).unwrap();
        let lf = lock_file(&locks, &cfg);
        // holder: takes the lock on fd 9, writes a key while holding it, then releases
        let script = format!(
            "exec 9>>'{lf}'; flock -x 9; echo locked; sleep 0.6; printf '%s' '{{\"other\":1,\"list\":[\"/other\"]}}' > '{cfg}'; exit 0",
            lf = lf.display(),
            cfg = cfg.display()
        );
        let mut ch = std::process::Command::new("sh").arg("-c").arg(script).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(ch.stdout.take().unwrap()), &mut line).unwrap();
        assert_eq!(line.trim(), "locked");
        let t0 = std::time::Instant::now();
        update_in(&locks, &cfg, &[Op::PushRecent("/mine".into())]).unwrap();
        assert!(t0.elapsed().as_millis() >= 300, "update did not wait for the holder ({:?})", t0.elapsed());
        ch.wait().unwrap();
        let v = read_value_in(&locks, &cfg);
        assert_eq!(v["list"], serde_json::json!(["/mine", "/other"]), "{v}");
        assert_eq!(v["other"], 1, "{v}");
    }

    /// treefold: SetIn merges one key into a sub-object; siblings, unknown keys
    /// and every top-level key round-trip, a non-object parent is replaced
    #[test]
    fn cfgstore_set_in_merges_one_key_and_keeps_the_rest() {
        let d = tmp("setin");
        let (cfg, locks) = (d.join(".opensidian.json"), d.join("locks"));
        fs::write(&cfg, r#"{"theme":"dark","localStorage":{"aaaa-file-explorer-unfold":["x"],"foreign":"keep"}}"#).unwrap();
        update_in(&locks, &cfg, &[Op::SetIn("localStorage".into(), "bbbb-bookmarks-folds".into(), serde_json::json!(["item-1"]))]).unwrap();
        update_in(&locks, &cfg, &[Op::SetIn("localStorage".into(), "aaaa-file-explorer-unfold".into(), serde_json::json!([]))]).unwrap();
        let v = read_value_in(&locks, &cfg);
        assert_eq!(v["theme"], "dark", "{v}");
        assert_eq!(v["localStorage"], serde_json::json!({"aaaa-file-explorer-unfold": [], "foreign": "keep", "bbbb-bookmarks-folds": ["item-1"]}), "{v}");
        let mut w = serde_json::json!({"localStorage": 7});
        apply(&mut w, &[Op::SetIn("localStorage".into(), "k".into(), serde_json::json!(1))]);
        assert_eq!(w, serde_json::json!({"localStorage": {"k": 1}}));
    }

    /// treefold: InsertIn is insert-if-absent — the first id minted for a vault
    /// wins, a later (racing) mint is a no-op; null counts as absent
    #[test]
    fn cfgstore_insert_in_first_writer_wins() {
        let mut v = serde_json::json!({"vault_ids": {"/v/b": null}});
        apply(&mut v, &[Op::InsertIn("vault_ids".into(), "/v/a".into(), serde_json::json!("1111"))]);
        apply(&mut v, &[Op::InsertIn("vault_ids".into(), "/v/a".into(), serde_json::json!("2222"))]);
        apply(&mut v, &[Op::InsertIn("vault_ids".into(), "/v/b".into(), serde_json::json!("3333"))]);
        assert_eq!(v["vault_ids"], serde_json::json!({"/v/a": "1111", "/v/b": "3333"}));
        // two "windows" racing through the real locked path on one file
        let d = tmp("insin");
        let (cfg, locks) = (d.join(".opensidian.json"), d.join("locks"));
        let hs: Vec<_> = (0..8)
            .map(|i| {
                let (cfg, locks) = (cfg.clone(), locks.clone());
                std::thread::spawn(move || update_in(&locks, &cfg, &[Op::InsertIn("vault_ids".into(), "/v/c".into(), serde_json::json!(format!("id{i}")))]).unwrap())
            })
            .collect();
        hs.into_iter().for_each(|h| {
            h.join().unwrap();
        });
        let first = read_value_in(&locks, &cfg)["vault_ids"]["/v/c"].clone();
        assert!(first.as_str().is_some_and(|s| s.starts_with("id")), "{first}");
        update_in(&locks, &cfg, &[Op::InsertIn("vault_ids".into(), "/v/c".into(), serde_json::json!("late"))]).unwrap();
        assert_eq!(read_value_in(&locks, &cfg)["vault_ids"]["/v/c"], first);
    }

    #[test]
    fn cfgstore_list_remove_and_rename_keep_order_and_last() {
        let mut v = serde_json::json!({"last":"/a","list":["/a","/b","/c"],"theme":"dark"});
        apply(&mut v, &[Op::ListRename("/b".into(), "/b2".into())]);
        assert_eq!(v["list"], serde_json::json!(["/a", "/b2", "/c"]));
        assert_eq!(v["last"], "/a");
        apply(&mut v, &[Op::ListRemove("/b2".into())]);
        assert_eq!(v["list"], serde_json::json!(["/a", "/c"]));
        apply(&mut v, &[Op::ListRename("/a".into(), "/z".into())]);
        assert_eq!((v["last"].as_str(), v["theme"].as_str()), (Some("/z"), Some("dark")));
        assert_eq!(v["list"], serde_json::json!(["/z", "/c"]));
    }

    fn grant74(program: &str) -> crate::spawn_allow::Grant {
        crate::spawn_allow::Grant { vault: "/v".into(), plugin: "obsidian-git".into(), plugin_sha256: "p".into(), program: program.into(), program_sha256: "x".into(), added: 1, plugin_version: "2.0".into() }
    }

    /// #74: a grant written through its Op is on disk and read back by a fresh reader (the
    /// next process start reads only the file), other keys survive; revoke removes it
    #[test]
    fn cfgstore_spawn_allow_grant_persists_across_restart_and_revoke_drops_it() {
        let d = tmp("spawnallow");
        let (cfg, locks) = (d.join(".opensidian.json"), d.join("locks"));
        fs::write(&cfg, r#"{"theme":"dark"}"#).unwrap();
        update_in(&locks, &cfg, &[Op::SpawnAllowAdd(grant74("/usr/bin/git")), Op::SpawnAllowAdd(grant74("/usr/bin/ssh"))]).unwrap();
        // "restart": nothing in memory, the file alone
        let v: Value = serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
        let g = crate::spawn_allow::grants(&v);
        assert_eq!(g, vec![grant74("/usr/bin/git"), grant74("/usr/bin/ssh")], "{v}");
        assert_eq!(v["theme"], "dark");
        update_in(&locks, &cfg, &[Op::SpawnAllowRevoke { vault: "/v".into(), plugin: "obsidian-git".into(), program: "/usr/bin/git".into() }]).unwrap();
        assert_eq!(crate::spawn_allow::grants(&read_value_in(&locks, &cfg)), vec![grant74("/usr/bin/ssh")]);
    }

    /// #74: the generic Ops (what page-reachable commands send: Set, SetIn, MergeIn,
    /// InsertIn) can neither create nor wipe a grant
    #[test]
    fn cfgstore_generic_ops_cannot_write_spawn_allow() {
        let key = crate::spawn_allow::KEY;
        let fake = serde_json::to_value(vec![grant74("/bin/sh")]).unwrap();
        let mut v = serde_json::json!({});
        apply(&mut v, &[Op::Set(key.into(), fake.clone()), Op::SetIn(key.into(), "0".into(), fake[0].clone()), Op::InsertIn(key.into(), "0".into(), fake[0].clone()), Op::MergeIn(key.into(), "0".into(), fake[0].clone())]);
        assert!(crate::spawn_allow::grants(&v).is_empty(), "a generic op created a grant: {v}");
        assert!(v.get(key).is_none(), "{v}");
        let mut v = serde_json::json!({});
        apply(&mut v, &[Op::SpawnAllowAdd(grant74("/usr/bin/git"))]);
        apply(&mut v, &[Op::Set(key.into(), serde_json::json!([])), Op::MergeIn(key.into(), "x".into(), serde_json::json!({}))]);
        assert_eq!(crate::spawn_allow::grants(&v), vec![grant74("/usr/bin/git")], "a generic op wiped a grant: {v}");
    }

    /// #144: the "security" key is written by Op::SecuritySet only, one known boolean
    /// field at a time, merged; a generic op naming the key and an unknown field change nothing
    #[test]
    fn security_key_is_written_only_by_its_own_op() {
        let k = crate::security::KEY;
        let mut v = serde_json::json!({"theme": "x", k: {"webgl": false}});
        apply(&mut v, &[Op::SecuritySet("offline".into(), true)]);
        assert_eq!(v[k], serde_json::json!({"webgl": false, "offline": true}), "merge, other fields kept");
        assert_eq!(v["theme"], "x");
        let before = v.clone();
        apply(&mut v, &[
            Op::Set(k.into(), serde_json::json!({})),
            Op::SetIn(k.into(), "offline".into(), serde_json::json!(false)),
            Op::MergeIn(k.into(), "offline".into(), serde_json::json!({})),
            Op::InsertIn(k.into(), "lockdown".into(), serde_json::json!(true)),
            Op::SecuritySet("__proto__".into(), true),
            Op::SecuritySet("plugins_trusted".into(), true),
        ]);
        assert_eq!(v, before, "a generic op or an unknown field changed the security key");
        let mut w = serde_json::json!({k: 3});
        apply(&mut w, &[Op::SecuritySet("jit".into(), false)]);
        assert_eq!(w[k], serde_json::json!({"jit": false}), "a malformed key is replaced by an object");
    }

    /// #295: Microphone is written by Op::SecurityMic only, and only "ask" / "off"; merged with the
    /// switches; a generic op or the boolean op cannot write it
    #[test]
    fn mic295_microphone_written_only_by_its_own_op() {
        let k = crate::security::KEY;
        let mut v = serde_json::json!({k: {"webgl": false}});
        apply(&mut v, &[Op::SecurityMic("off".into())]);
        assert_eq!(v[k], serde_json::json!({"webgl": false, "microphone": "off"}));
        let before = v.clone();
        apply(&mut v, &[
            Op::SecurityMic("allow".into()),
            Op::SecurityMic("".into()),
            Op::SecuritySet("microphone".into(), true),
            Op::SetIn(k.into(), "microphone".into(), serde_json::json!("ask")),
        ]);
        assert_eq!(v, before, "an invalid value or a foreign op changed the microphone");
        apply(&mut v, &[Op::SecurityMic("ask".into())]);
        assert_eq!(v[k]["microphone"], "ask");
    }

    /// devaccess: a Device access row is written by Op::SecurityDev only, only for a known row and
    /// a valid value; a generic op, the boolean op or the microphone op cannot write a row
    #[test]
    fn devacc_rows_written_only_by_their_own_op() {
        let k = crate::security::KEY;
        let mut v = serde_json::json!({k: {"webgl": false, "microphone": "off"}});
        apply(&mut v, &[Op::SecurityDev("camera".into(), "ask".into())]);
        assert_eq!(v[k], serde_json::json!({"webgl": false, "microphone": "off", "camera": "ask"}));
        let before = v.clone();
        apply(&mut v, &[
            Op::SecurityDev("camera".into(), "allow".into()),
            Op::SecurityDev("camera".into(), "".into()),
            Op::SecurityDev("screen".into(), "always".into()),
            Op::SecurityDev("microphone".into(), "always".into()),
            Op::SecurityDev("lockdown".into(), "off".into()),
            Op::SecuritySet("camera".into(), true),
            Op::SetIn(k.into(), "location".into(), serde_json::json!("always")),
            Op::MergeIn(k.into(), "pointerLock".into(), serde_json::json!("always")),
        ]);
        assert_eq!(v, before, "an invalid row / value or a foreign op changed a Device access row");
        apply(&mut v, &[Op::SecurityDev("pointerLock".into(), "off".into())]);
        assert_eq!(v[k]["pointerLock"], "off");
    }

    fn pin251(c: char) -> crate::plugin_pins::Pin {
        let h: String = std::iter::repeat_n(c, 64).collect();
        crate::plugin_pins::Pin { main: h.clone(), manifest: h, styles: None, version: "1.0".into(), by: "ack".into(), at: 1 }
    }

    /// #251: a pin written through its Op persists (the next start reads only the file), the file is
    /// owner-only (0600), and the generic Ops can neither create, replace nor wipe the pins
    #[test]
    #[cfg(unix)] // file modes
    fn cfgstore_plugin_pins_only_through_their_ops_and_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmp("pins251");
        let (cfg, locks) = (d.join(".opensidian.json"), d.join("locks"));
        fs::write(&cfg, r#"{"theme":"dark"}"#).unwrap();
        fs::set_permissions(&cfg, fs::Permissions::from_mode(0o644)).unwrap();
        let set = Op::PluginPinSet { vault: "1:2".into(), plugin: "good".into(), pin: pin251('a') };
        assert_eq!(update_in(&locks, &cfg, &[set]), Ok(Wrote::Renamed));
        assert_eq!(fs::metadata(&cfg).unwrap().permissions().mode() & 0o777, 0o600, "the config is not owner-only");
        let v: Value = serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(crate::plugin_pins::pin(&v, Some("1:2"), "good"), Ok(Some(pin251('a'))), "{v}");
        assert_eq!(v["theme"], "dark");
        let key = crate::plugin_pins::KEY;
        let forged = serde_json::json!({"1:2": {"good": pin251('b'), "evil": pin251('c')}});
        let mut w = v.clone();
        apply(&mut w, &[Op::Set(key.into(), forged.clone()), Op::SetIn(key.into(), "1:2".into(), forged["1:2"].clone()), Op::InsertIn(key.into(), "9:9".into(), forged["1:2"].clone()), Op::MergeIn(key.into(), "1:2".into(), forged["1:2"].clone())]);
        assert_eq!(w, v, "a generic op changed the pins");
        let mut e = serde_json::json!({});
        apply(&mut e, &[Op::Set(key.into(), forged)]);
        assert!(e.get(key).is_none(), "a generic op created pins: {e}");
        update_in(&locks, &cfg, &[Op::PluginPinDrop { vault: "1:2".into(), plugin: "good".into() }]).unwrap();
        assert_eq!(crate::plugin_pins::pin(&read_value_in(&locks, &cfg), Some("1:2"), "good"), Ok(None));
    }

    /// #288 review (CodeAnt): the in-place fallback (create/rename refused) leaves the config
    /// owner-only as well, even when the file existed with 0644
    #[test]
    #[cfg(unix)] // file modes
    fn cfgstore_in_place_fallback_is_owner_only_too() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmp("inplace288");
        let (dir, locks) = (d.join("ro"), d.join("locks"));
        fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join(".opensidian.json");
        fs::write(&cfg, r#"{"theme":"dark"}"#).unwrap();
        fs::set_permissions(&cfg, fs::Permissions::from_mode(0o644)).unwrap();
        // the directory refuses the temp file: the rename path fails with EACCES
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let w = update_in(&locks, &cfg, &[Op::Set("k".into(), serde_json::json!(1))]);
        let mode = fs::metadata(&cfg).unwrap().permissions().mode() & 0o777;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        eprintln!("cfgstore_in_place_fallback_is_owner_only_too: wrote {w:?}");
        assert!(w.is_ok(), "{w:?}");
        assert_eq!(mode, 0o600, "the config is not owner-only after {w:?}");
        let v: Value = serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!((v["theme"].as_str(), v["k"].as_i64()), (Some("dark"), Some(1)));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn cfgstore_in_place_fallback_codes_are_the_platform_ones() {
        #[cfg(not(windows))]
        let (yes, no) = ([1, 13, 18], [5, 32, 17]);
        // 09-F7: on Windows 1/13/18 are ERROR_INVALID_FUNCTION/INVALID_DATA/NO_MORE_FILES
        #[cfg(windows)]
        let (yes, no) = ([5, 32, 17], [1, 13, 18]);
        for c in yes {
            assert!(wants_in_place(Some(c)), "{c} should fall back");
        }
        for c in no {
            assert!(!wants_in_place(Some(c)), "{c} should not fall back");
        }
        assert!(!wants_in_place(None));
        assert!(!wants_in_place(Some(2)));
    }

    #[cfg(windows)]
    #[test]
    fn cfgstore_win_replace_retries_past_a_share_lock_and_lands_renamed() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = tmp("sharelock");
        let (cfg, locks) = (d.join(".opensidian.json"), d.join("locks"));
        fs::write(&cfg, r#"{"theme":"light"}"#).unwrap();
        // a scanner/sync client holding the config open WITHOUT FILE_SHARE_DELETE (read share only)
        let held = OpenOptions::new().read(true).share_mode(0x1).open(&cfg).unwrap();
        let rel = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            drop(held);
        });
        let r = update_in(&locks, &cfg, &[Op::Set("theme".into(), serde_json::json!("dark"))]);
        rel.join().unwrap();
        assert_eq!(r, Ok(Wrote::Renamed));
        assert_eq!(read_value_in(&locks, &cfg)["theme"], "dark");
        // no temp left behind
        let left: Vec<_> = fs::read_dir(&d).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".tmp.")).collect();
        assert!(left.is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    fn cfgstore_win_replace_gives_up_with_the_os_error_while_locked() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = tmp("sharelock2");
        let (t, tmpf) = (d.join("cfg.json"), d.join("cfg.json.tmp"));
        fs::write(&t, "old").unwrap();
        fs::write(&tmpf, "new").unwrap();
        let held = OpenOptions::new().read(true).share_mode(0x1).open(&t).unwrap();
        let e = replace_retrying(&tmpf, &t, 3, std::time::Duration::from_millis(5)).unwrap_err();
        assert!(matches!(e.raw_os_error(), Some(5 | 32)), "{e:?}");
        drop(held);
        replace_retrying(&tmpf, &t, 3, std::time::Duration::from_millis(5)).unwrap();
        assert_eq!(fs::read_to_string(&t).unwrap(), "new");
        let _ = fs::remove_dir_all(&d);
    }

    /// dev-red3 (develop 57d9c2f4 RED: harness agentdeny "~/.opensidian.json changed in the burst",
    /// agentconsent "changed after Cancel"): the update check's throttle / dismiss / seen bookkeeping
    /// is not a user setting. Applied to the CONFIG its Ops change nothing; the config keeps only
    /// what the user set.
    #[test]
    fn update_bookkeeping_never_lands_in_the_user_config() {
        let mut v = serde_json::json!({"last": "/v", "theme": "dark", "updateAuto": true});
        let before = v.clone();
        apply(&mut v, &[Op::UpdateAutoClaim(1_765_700_000, "7-1".into()), Op::UpdateDismissed("0.9.7".into()), Op::UpdateSeen("0.9.7".into())]);
        assert_eq!(v, before, "an update bookkeeping Op wrote into ~/.opensidian.json");
    }

    /// dev-red3: the bookkeeping file is written like the config (locked RMW, atomic rename, 0600),
    /// takes ONLY the update Ops, and a write of it leaves the config file untouched
    #[test]
    fn update_state_file_is_its_own_owner_only_file_and_takes_only_update_ops() {
        let d = tmp("updstate");
        let (cfg, state, locks) = (d.join(".opensidian.json"), d.join(".opensidian-updates.json"), d.join("locks"));
        let cfg_bytes = r#"{"theme":"light","list":["/a"]}"#;
        fs::write(&cfg, cfg_bytes).unwrap();
        let ops = [
            Op::UpdateAutoClaim(1_765_700_000, "7-1".into()),
            Op::UpdateDismissed("0.9.7".into()),
            Op::UpdateSeen("0.9.7".into()),
            Op::Set("theme".into(), serde_json::json!("dark")),
            Op::PushRecent("/b".into()),
            Op::UpdateForget,
        ];
        assert_eq!(update_state_in(&locks, &state, &ops), Ok(Wrote::Renamed));
        assert_eq!(fs::read_to_string(&cfg).unwrap(), cfg_bytes, "writing the update state changed the config");
        let s = read_value_in(&locks, &state);
        assert_eq!(s, serde_json::json!({"updateAutoLast": {"t": 1_765_700_000u64, "id": "7-1"}, "updateDismissed": "0.9.7", "updateSeen": "0.9.7"}), "only the update Ops apply: {s}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&state).unwrap().permissions().mode() & 0o777, 0o600, "the update state file is not owner-only");
        }
        assert_ne!(lock_file(&locks, &cfg), lock_file(&locks, &state), "one lock for two files");
        let strays: Vec<_> = fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name()).filter(|n| n.to_string_lossy().contains(".tmp.")).collect();
        assert!(strays.is_empty(), "temp left behind: {strays:?}");
        // the config Op that ends a migration drops exactly the three keys
        let mut v = serde_json::json!({"theme": "dark", "updateAuto": false, "updateSeen": "0.9.6", "updateDismissed": "0.9.6", "updateAutoLast": {"t": 1, "id": "x"}});
        apply(&mut v, &[Op::UpdateForget]);
        assert_eq!(v, serde_json::json!({"theme": "dark", "updateAuto": false}));
        let _ = fs::remove_dir_all(&d);
    }
}
