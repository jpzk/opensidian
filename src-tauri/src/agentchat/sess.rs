// SPDX-License-Identifier: GPL-3.0-or-later
/*! agent-core: the chat session commands (design §5, §2.1). A session is its markdown file in
the vault's sessions folder; its id everywhere (Runs, perm, events) is the vault-relative path.

Every command derives the vault from the calling window and checks the core plugin switch. A
session path from the page is accepted only as a direct `.md` child of the CONFIGURED sessions
folder (`session_rel`). Sending builds the run in Rust: model from the whitelist (the page's
choice, else the file's model by display name, else the default), endpoint + key from config +
keyring (the key never reaches the page or the file), system prompt (text or vault note) + the
file's history + the new message. Events go to the window that sent; the md::Writer between the
run and the window keeps the file. Nothing a session file says can grant anything: permissions
come only from config + the inline answer (perm.rs).
*/
use super::pmode::{self, ChatMode};
use super::{cfg, cmds, keys, md, net, perm, prompts, run, tools};
use crate::{vaultfs, Vault};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

/// a session file larger than this is not opened
pub const FILE_MAX: u64 = 4 << 20;
/// a system prompt note larger than this falls back to the default
pub const PROMPT_NOTE_MAX: u64 = 256 << 10;

static RUNS: LazyLock<Arc<run::Runs>> = LazyLock::new(|| Arc::new(run::Runs::new()));

/// the runs of this process (app exit: cancel_all)
pub fn runs() -> &'static Arc<run::Runs> {
    &RUNS
}

/// the Writer of each session's current run, (vault id, session path) -> Writer: a rename while
/// it runs goes through it (else the next flush would undo it), a removal closes it after the run
static WRITERS: LazyLock<Mutex<HashMap<(String, String), Weak<md::Writer>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn writer_of(vault: &str, rel: &str) -> Option<Arc<md::Writer>> {
    let mut m = WRITERS.lock().unwrap_or_else(|e| e.into_inner());
    m.retain(|_, w| w.strong_count() > 0);
    m.get(&(vault.to_string(), rel.to_string())).and_then(Weak::upgrade)
}

/// how long a removal waits for a cancelled run to end
const DELETE_WAIT: Duration = Duration::from_secs(5);

/// a session's status for the list (agent-ux item 3): what this process knows wins over the
/// file (a file saying "running" with no run here = a crash or another device: idle)
pub fn status_of(file_status: &str, running: bool, waiting: usize) -> &'static str {
    if waiting > 0 {
        "waiting"
    } else if running {
        "running"
    } else if file_status == "error" {
        "error"
    } else {
        "idle"
    }
}

/// a session path from the page -> the vault-relative path, only as a direct `.md` child of
/// `folder` (no traversal, no hidden name, no separators but `/`)
pub fn session_rel(folder: &str, path: &str) -> Result<String, String> {
    let p = path.trim().trim_start_matches('/');
    let bad = || format!("agent: {path:?} is not a session of the sessions folder {folder:?}");
    let (dir, name) = p.rsplit_once('/').ok_or_else(bad)?;
    if dir != folder || name.starts_with('.') || !name.ends_with(".md") || name.len() <= 3 || name.contains(['\\', ':', '\0']) || name.contains("..") {
        return Err(bad());
    }
    Ok(p.to_string())
}

/// does the session list show `rel`? Not once the user removed it (#720) — but a running session is
/// always shown: nothing works, or waits for an answer, unseen
pub fn listed(rel: &str, removed: &[String], running: &[String]) -> bool {
    running.iter().any(|r| r == rel) || !removed.iter().any(|r| r == rel)
}

/// the model of a send: the page's choice (an entry id), else the file's model (display name),
/// else the default, else the first entry — always one of the whitelist
pub fn pick_model<'a>(c: &'a cfg::Cfg, chosen: Option<&str>, file_model: &str) -> Result<&'a cfg::ModelEntry, String> {
    if let Some(id) = chosen.filter(|s| !s.is_empty()) {
        return c.model(id).ok_or_else(|| "agent: that model is not in the Agent's model list".to_string());
    }
    c.models
        .iter()
        .find(|m| !file_model.is_empty() && m.name == file_model)
        .or_else(|| c.default_model.as_deref().and_then(|id| c.model(id)))
        .or_else(|| c.models.first())
        .ok_or_else(|| "agent: no model is set up (Settings › Agent › Models)".to_string())
}

/// the mode a NEW chat starts in, from the vault's stored default (cfg::VaultCfg::default_mode);
/// anything unknown is Ask first (never wider than asked for)
pub fn new_chat_mode(default_mode: &str) -> ChatMode {
    ChatMode::parse(default_mode).unwrap_or(ChatMode::Ask)
}

pub fn sha_hex(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}

/// the system prompt in force + a warning when the configured note could not be used
pub fn prompt_of(c: &cfg::Cfg, read_note: &dyn Fn(&str) -> Result<String, String>) -> (String, Option<String>) {
    if !c.prompt.note_mode {
        return (c.prompt_text().to_string(), None);
    }
    match read_note(&c.prompt.note) {
        Ok(t) if !t.trim().is_empty() => (t, None),
        Ok(_) => (cfg::DEFAULT_PROMPT.to_string(), Some(format!("The system prompt note {} is empty; the default prompt is used.", c.prompt.note))),
        Err(e) => (cfg::DEFAULT_PROMPT.to_string(), Some(format!("The system prompt note {} cannot be read ({e}); the default prompt is used.", c.prompt.note))),
    }
}

/// system prompt + the file's history + the new user message
pub fn messages(system: &str, s: &md::Session, text: &str) -> Vec<Value> {
    let mut m = vec![json!({"role": "system", "content": system})];
    m.extend(md::history(s));
    m.push(json!({"role": "user", "content": text}));
    m
}

/// a session as the chat log shows it
pub fn view(vault: &str, path: &str, s: &md::Session) -> Value {
    let items: Vec<Value> = s
        .items
        .iter()
        .map(|it| match it {
            md::Item::User(t) => json!({"kind": "user", "text": t}),
            md::Item::Assistant(t) => json!({"kind": "assistant", "text": t}),
            md::Item::Tool { name, args, result, error } => json!({"kind": "tool", "name": name, "args": args, "result": result, "error": error}),
            md::Item::Perm { tool, target, outcome } => json!({"kind": "perm", "tool": tool, "target": target, "outcome": outcome}),
        })
        .collect();
    let m = &s.meta;
    let running = RUNS.running().iter().any(|r| r == path);
    let waiting = perm::table().waiting(path);
    json!({
        "path": path, "title": m.title, "created": m.created, "updated": m.updated, "model": m.model,
        "endpoint": m.endpoint, "status": m.status, "items": items,
        "running": running, "waiting": waiting, "state": status_of(&m.status, running, waiting),
        "mode": pmode::modes().get(vault, path).as_str(),
    })
}

fn read_text(root: &Path, rel: &str, cap: u64) -> Result<String, String> {
    let b = vaultfs::read(root, Path::new(rel), cap).map_err(|e| e.to_string())?;
    String::from_utf8(b).map_err(|_| "not UTF-8 text".to_string())
}

/// a regular file (a symlink is not one)
fn is_file(root: &Path, rel: &str) -> bool {
    std::fs::symlink_metadata(root.join(rel)).is_ok_and(|m| m.is_file())
}

fn exists(root: &Path, rel: &str) -> bool {
    std::fs::symlink_metadata(root.join(rel)).is_ok()
}

/// vaultfs atomic replace of the session file (its folder created first)
struct VaultStore {
    root: std::path::PathBuf,
}

impl md::Store for VaultStore {
    fn save(&self, path: &str, text: &str) -> Result<(), String> {
        let rel = Path::new(path);
        if let Some(dir) = rel.parent().filter(|d| !d.as_os_str().is_empty()) {
            vaultfs::mkdir_p(&self.root, dir).map_err(|e| e.to_string())?;
        }
        vaultfs::write_atomic(&self.root, rel, text.as_bytes()).map_err(|e| e.to_string())
    }
}

fn folder_of(key: &crate::mcp::cfg::Key) -> String {
    cmds::stored(key).vault(&key.id).folder
}

fn not_running(path: &str) -> Result<(), String> {
    if RUNS.running().iter().any(|r| r == path) {
        return Err("agent: this session is running; stop it first".into());
    }
    Ok(())
}

/* The session list: the sessions folder's notes (the index — synced files appear), newest
   first by frontmatter `updated`, else the file time; plus which are running / waiting. Without the
   ones the user took out of the list (#720); a running session is always listed.
   gate: core plugin on; vault-confined read of the configured folder only (vaultfs). */
#[tauri::command]
pub(crate) fn agentchat_sessions(v: tauri::State<'_, Vault>) -> Result<Value, String> {
    let (p, key) = cmds::window_vault(&v)?;
    cmds::require_on(&p)?;
    let vc = cmds::stored(&key).vault(&key.id);
    let (folder, running_now) = (vc.folder, RUNS.running());
    let prefix = format!("{folder}/");
    let names: Vec<String> = v.index.lock().unwrap_or_else(|e| e.into_inner()).names().to_vec();
    let mut files = Vec::new();
    for n in names.iter().filter(|n| n.strip_prefix(&prefix).is_some_and(|r| !r.contains('/'))) {
        let rel = format!("{n}.md");
        if !listed(&rel, &vc.removed, &running_now) {
            continue;
        }
        let Ok(text) = read_text(&p, &rel, FILE_MAX) else { continue };
        let mtime = std::fs::symlink_metadata(p.join(&rel))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        files.push((rel, mtime, text));
    }
    let mut rows = md::list(files);
    for r in rows.iter_mut() {
        let path = r["path"].as_str().unwrap_or("").to_string();
        let running = RUNS.running().contains(&path);
        let waiting = perm::table().waiting(&path);
        r["running"] = json!(running);
        r["waiting"] = json!(waiting);
        r["state"] = json!(status_of(r["status"].as_str().unwrap_or(""), running, waiting));
        r["activity"] = json!(if running { writer_of(&key.id, &path).map(|w| w.activity()).unwrap_or_default() } else { String::new() });
        r["mode"] = json!(pmode::modes().get(&key.id, &path).as_str());
    }
    Ok(json!({"folder": folder, "sessions": rows}))
}

/* A new session: a free file name from the window's local time (the file is written with the
   first message). gate: core plugin on; the name is made here (md::stem, md::pick), not by the page. */
#[tauri::command]
pub(crate) fn agentchat_session_new(v: tauri::State<'_, Vault>, tm: crate::datefmt::Tm) -> Result<Value, String> {
    let (p, key) = cmds::window_vault(&v)?;
    cmds::require_on(&p)?;
    let folder = folder_of(&key);
    let stem = md::stem(&tm).ok_or("agent: bad local time")?;
    let path = md::pick(&folder, &stem, &|rel| exists(&p, rel)).ok_or("agent: no free session file name")?;
    // Settings › Agent › New chats: the vault's default mode (Auto edit was consented to natively
    // when it was set, cmds.rs); visible in the composer and lowered from there per chat
    let start = new_chat_mode(&cmds::stored(&key).vault(&key.id).default_mode);
    if start != ChatMode::Ask {
        pmode::modes().set(&key.id, &path, start);
        eprintln!("[agentchat] mode {} {path}: new chat starts in {} (Settings default)", key.id, start.as_str());
    }
    Ok(view(&key.id, &path, &md::Session::default()))
}

/* Open a session: its file parsed back into the chat log (nothing in it grants anything).
   gate: core plugin on; session_rel confines the path to the sessions folder. */
#[tauri::command]
pub(crate) fn agentchat_session_open(v: tauri::State<'_, Vault>, path: String) -> Result<Value, String> {
    let (p, key) = cmds::window_vault(&v)?;
    cmds::require_on(&p)?;
    let rel = session_rel(&folder_of(&key), &path)?;
    let s = if exists(&p, &rel) { md::parse(&read_text(&p, &rel, FILE_MAX)?) } else { md::Session::default() };
    Ok(view(&key.id, &rel, &s))
}

/* Send a message: the run starts in Rust (model from the whitelist, key from the keyring, prompt,
   history from the file) and streams to THIS window. gate: core plugin on; session_rel; the key
   never leaves Rust (net.rs), the file gets the endpoint NAME only. */
#[tauri::command]
pub(crate) async fn agentchat_send(app: tauri::AppHandle, win: tauri::Window, v: tauri::State<'_, Vault>, path: String, text: String, model: Option<String>) -> Result<Value, String> {
    let (p, key) = cmds::window_vault(&v)?;
    cmds::require_on(&p)?;
    let c = cmds::stored(&key);
    let rel = session_rel(&c.vault(&key.id).folder, &path)?;
    not_running(&rel)?;
    let typed = text.trim().to_string();
    if typed.is_empty() {
        return Err("agent: an empty message".into());
    }
    // #723: "/name" -> the note agent/prompts/name.md. The whole text goes into the file and the chat, so the
    // history the model gets later is what it got now
    let index = v.index.lock().unwrap_or_else(|e| e.into_inner()).names().to_vec();
    let expanded = prompts::expand(&typed, &index, &|rel| prompts::read(&p, rel))?;
    let text = expanded.clone().unwrap_or_else(|| typed.clone());
    let mut s = if exists(&p, &rel) { md::parse(&read_text(&p, &rel, FILE_MAX)?) } else { md::Session::default() };
    let m = pick_model(&c, model.as_deref(), &s.meta.model)?.clone();
    let ep = c.endpoint(&m.endpoint).cloned().ok_or("agent: the model's endpoint is gone (Settings › Agent)")?;
    let eid = ep.id.clone();
    let api_key = tauri::async_runtime::spawn_blocking(move || keys::get(&keys::Os, &eid)).await.map_err(|e| e.to_string())??;
    let root = p.clone();
    let (system, warn) = prompt_of(&c, &|note| read_text(&root, note, PROMPT_NOTE_MAX));
    let history_msgs = messages(&system, &s, &text);
    if s.meta.created.is_empty() {
        s.meta.created = md::now_iso();
    }
    s.meta.model = m.name.clone();
    s.meta.endpoint = ep.name.clone();
    s.meta.system_prompt_sha = sha_hex(&system);
    if expanded.is_some() && s.meta.title.trim().is_empty() {
        s.meta.title = md::title_of(&typed); // "/summarize …", not the prompt's first line
    }
    let label = win.label().to_string();
    let inner: Arc<dyn run::Emit> = Arc::new(run::WinEmit { app: app.clone(), label: label.clone() });
    if let Some(w) = warn {
        inner.emit(&rel, json!({"kind": "warning", "message": w}));
    }
    let writer = Arc::new(md::Writer::new(rel.clone(), s, Arc::clone(&inner), Arc::new(VaultStore { root: p.clone() }), Arc::new(md::now_iso)));
    let notify: Arc<dyn tools::Notify> = Arc::new(tools::AppNotify { app: app.clone() });
    let emit: Arc<dyn run::Emit> = writer.clone();
    let (exec, shared) = tools::app_exec(&app);
    let ck = key.clone();
    let agent_tools = tools::AgentTools::new(tools::Ctx {
        root: p.clone(),
        vault: key.id.clone(),
        index: Arc::clone(&v.index),
        shared,
        exec,
        cfg: Arc::new(move || cmds::stored(&ck)),
        notify: Arc::clone(&notify),
        ask: Some(perm::asker(perm::table(), label, key.id.clone(), Arc::clone(&emit), notify)),
        net: Arc::new(net::Os),
        mode: {
            let (vid, r) = (key.id.clone(), rel.clone());
            Arc::new(move || pmode::modes().get(&vid, &r))
        },
    });
    let job = run::Job { session: rel.clone(), url: run::completions_url(&ep.base), key: api_key, model: m.model.clone(), messages: history_msgs, max_steps: run::MAX_STEPS };
    // a removed session (still open in another window) the user goes on with is listed again (#720)
    if c.vault(&key.id).removed.contains(&rel) {
        cmds::write(&key, vec![cfg::Change::Removed { vault: key.id.clone(), add: Vec::new(), drop: vec![rel.clone()] }])?;
    }
    // claim the session before the message is written, so a second send cannot interleave
    not_running(&rel)?;
    WRITERS.lock().unwrap_or_else(|e| e.into_inner()).insert((key.id.clone(), rel.clone()), Arc::downgrade(&writer));
    writer.user(&text);
    run::spawn(Arc::clone(&RUNS), job, Arc::new(net::Os), Arc::new(agent_tools), emit, Box::new(|_| {}))?;
    Ok(json!({"path": rel, "model": m.name, "endpoint": ep.name, "text": expanded}))
}

/* Stop a running session. gate: core plugin on; session_rel. */
#[tauri::command]
pub(crate) fn agentchat_stop(v: tauri::State<'_, Vault>, path: String) -> Result<bool, String> {
    let (p, key) = cmds::window_vault(&v)?;
    cmds::require_on(&p)?;
    let rel = session_rel(&folder_of(&key), &path)?;
    Ok(RUNS.cancel(&rel))
}

/* The session's model (picker next to the input): stored in the frontmatter as the display name.
   gate: core plugin on; session_rel; only a whitelisted model; refused while the session runs. */
#[tauri::command]
pub(crate) fn agentchat_session_model(v: tauri::State<'_, Vault>, path: String, model: String) -> Result<Value, String> {
    let (p, key) = cmds::window_vault(&v)?;
    cmds::require_on(&p)?;
    let c = cmds::stored(&key);
    let rel = session_rel(&c.vault(&key.id).folder, &path)?;
    not_running(&rel)?;
    let m = c.model(&model).ok_or("agent: that model is not in the Agent's model list")?;
    if !exists(&p, &rel) {
        // a new session: nothing to store yet, the first send takes the page's choice
        return Ok(json!({"path": rel, "model": m.name}));
    }
    let mut s = md::parse(&read_text(&p, &rel, FILE_MAX)?);
    s.meta.model = m.name.clone();
    s.meta.endpoint = c.endpoint(&m.endpoint).map(|e| e.name.clone()).unwrap_or_default();
    s.meta.updated = md::now_iso();
    md::Store::save(&VaultStore { root: p.clone() }, &rel, &md::render(&s))?;
    Ok(json!({"path": rel, "model": m.name}))
}

/// the config change that takes `rel` out of the session list, and drops the entries whose file is
/// gone (deleted or renamed in the explorer): they hide nothing any more
fn removal(vault: &str, rel: &str, removed: &[String], file: &dyn Fn(&str) -> bool) -> cfg::Change {
    cfg::Change::Removed { vault: vault.into(), add: vec![rel.into()], drop: removed.iter().filter(|r| !file(r)).cloned().collect() }
}

/* Take a session out of the list (#720), after the page's confirm ("Remove session from the
   list?"). Its file is the transcript and stays in the vault: nothing here moves, deletes or edits
   it. What is remembered is its path, in the app's own config (cfg::VaultCfg::removed), so it
   stays out of the list after a restart; a message sent to it lists it again (agentchat_send).
   The file itself is deleted in the file explorer, like any note.
   A running session is stopped first (agent-ux item 4): its pending permission nonces are dropped
   (perm::Table::drop_session: they answer nothing any more), the run is cancelled and its permission
   mode forgotten. Its Writer stays open until the run ended (bounded wait), so the transcript has
   everything up to the stop, and is closed then: no later write.
   gate: core plugin on; session_rel (only a direct `.md` child of the configured sessions
   folder) and a regular file there (no symlink). */
#[tauri::command]
pub(crate) async fn agentchat_session_delete(v: tauri::State<'_, Vault>, path: String) -> Result<String, String> {
    let (p, key) = cmds::window_vault(&v)?;
    cmds::require_on(&p)?;
    let rel = session_rel(&folder_of(&key), &path)?;
    if !is_file(&p, &rel) {
        return Err("agent: no such session file".into());
    }
    let writer = writer_of(&key.id, &rel);
    // the pending nonces go BEFORE the cancel: the cancel fires the same Stop a waiting request
    // listens on, and that waiter would remove its own entry first (the count, and the log line
    // below, would then race to 0). A dropped request is a Deny, and the cancel follows at once.
    let dropped = perm::table().drop_session(&key.id, &rel);
    RUNS.cancel(&rel);
    pmode::modes().drop_session(&key.id, &rel);
    if dropped > 0 {
        eprintln!("[agentchat] delete {rel}: {dropped} pending permission request(s) dropped");
    }
    let r2 = rel.clone();
    let ended = tauri::async_runtime::spawn_blocking(move || {
        let t0 = std::time::Instant::now();
        while RUNS.running().contains(&r2) {
            if t0.elapsed() >= DELETE_WAIT {
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        true
    })
    .await
    .map_err(|e| e.to_string())?;
    if !ended {
        return Err("agent: the session did not stop in time; try again".into());
    }
    if let Some(w) = writer {
        w.close();
    }
    let removed = cmds::stored(&key).vault(&key.id).removed;
    cmds::write(&key, vec![removal(&key.id, &rel, &removed, &|r| is_file(&p, r))])?;
    // the config writer refuses without an error: say so instead of showing the row again
    if !cmds::stored(&key).vault(&key.id).removed.contains(&rel) {
        return Err(format!("agent: the list of removed sessions is full ({}); delete old session files in the file explorer", cfg::REMOVED_MAX));
    }
    eprintln!("[agentchat] removed {rel} from the session list; its file stays");
    Ok(rel)
}

/* Rename a session (agent-ux item 2): only the frontmatter `title` changes — the file keeps its
   name and folder (the start datetime), so no title can move or create a file anywhere. The
   title is cleaned (md::clean_title: one line, no control/bidi chars, capped). A running session
   is renamed through its Writer (else its next write would undo it).
   gate: core plugin on; session_rel; the file must exist; vaultfs read + atomic replace. */
#[tauri::command]
pub(crate) fn agentchat_session_rename(v: tauri::State<'_, Vault>, path: String, title: String) -> Result<Value, String> {
    let (p, key) = cmds::window_vault(&v)?;
    cmds::require_on(&p)?;
    let rel = session_rel(&folder_of(&key), &path)?;
    let t = md::clean_title(&title).ok_or("agent: a session name cannot be empty")?;
    if let Some(w) = writer_of(&key.id, &rel) {
        let t2 = t.clone();
        w.meta(move |m| m.title = t2);
        return Ok(json!({"path": rel, "title": t}));
    }
    if !exists(&p, &rel) {
        return Err("agent: send a first message before naming the session".into());
    }
    let mut s = md::parse(&read_text(&p, &rel, FILE_MAX)?);
    s.meta.title = t.clone();
    s.meta.updated = md::now_iso();
    md::Store::save(&VaultStore { root: p.clone() }, &rel, &md::render(&s))?;
    Ok(json!({"path": rel, "title": t}))
}

const HEAD_AUTO: &str = "Let the Agent edit notes without asking in this session?";

/// the native window's lines for Auto edit
pub fn auto_lines(rel: &str) -> Vec<String> {
    vec![
        format!("Session: {rel}"),
        "Auto edit: the Agent creates and edits notes in this session without the inline card.".into(),
        "File recovery keeps a snapshot before every write; the sessions folder stays protected.".into(),
        "Calls outside the Agent's folders, tools or commands still ask first.".into(),
        "Until you pick another mode, remove the session or restart the app.".into(),
    ]
}

/* The session's permission mode (agent-ux item 6): ask (Ask first) / edit (Auto edit) / read
   (Read only), per (vault, session), in this process only (pmode.rs). Switching TO Auto edit
   widens what runs without a card, so it needs the native consent window (consent::Kind::
   AgentChat through cmds::confirm, default Cancel) + an audit line; lowering it (revoke) needs
   none. gate: core plugin on; session_rel; mode parsed from a fixed set; nothing is stored in
   the session file or config, nothing a file says can set it. */
#[tauri::command]
pub(crate) async fn agentchat_session_mode(win: tauri::Window, v: tauri::State<'_, Vault>, path: String, mode: String) -> Result<Value, String> {
    let (p, key) = cmds::window_vault(&v)?;
    cmds::require_on(&p)?;
    let rel = session_rel(&folder_of(&key), &path)?;
    let to = ChatMode::parse(&mode).ok_or("agent: unknown permission mode")?;
    let from = pmode::modes().get(&key.id, &rel);
    if from.needs_consent(to) && !cmds::confirm(&win, HEAD_AUTO, &p, &auto_lines(&rel)).await? {
        return Ok(json!({"path": rel, "mode": from.as_str(), "cancelled": true}));
    }
    pmode::modes().set(&key.id, &rel, to);
    eprintln!("[agentchat] mode {} {rel}: {} -> {}", key.id, from.as_str(), to.as_str());
    Ok(json!({"path": rel, "mode": to.as_str()}))
}

/* After the sessions folder changed: move the old folder's session files into the new one (the
   offer the page makes; declining leaves them where they are). gate: core plugin on; both folders
   normalised (cfg::norm_folder), files only (direct `.md` children), the stock move path. */
#[tauri::command]
pub(crate) fn agentchat_sessions_move(v: tauri::State<'_, Vault>, from: String) -> Result<Value, String> {
    let (p, key) = cmds::window_vault(&v)?;
    cmds::require_on(&p)?;
    let from = cfg::norm_folder(&from)?;
    let vc = cmds::stored(&key).vault(&key.id);
    let to = vc.folder;
    if from == to {
        return Ok(json!({"moved": 0, "failed": []}));
    }
    vaultfs::mkdir_p(&p, Path::new(&to)).map_err(|e| e.to_string())?;
    let prefix = format!("{from}/");
    let mut ix = v.index.lock().unwrap_or_else(|e| e.into_inner());
    let names: Vec<String> = ix.names().iter().filter(|n| n.strip_prefix(&prefix).is_some_and(|r| !r.contains('/'))).cloned().collect();
    let (mut moved, mut failed) = (0usize, Vec::new());
    let (mut add, mut gone) = (Vec::new(), Vec::new());
    for n in names {
        if RUNS.running().contains(&format!("{n}.md")) {
            failed.push(json!({"name": n, "error": "running"}));
            continue;
        }
        let new = format!("{to}/{}", &n[prefix.len()..]);
        match crate::move_note_in(&p, &mut ix, &n, &new) {
            Ok(_) => {
                moved += 1;
                let old = format!("{n}.md");
                if vc.removed.contains(&old) {
                    add.push(format!("{new}.md"));
                    gone.push(old);
                }
            }
            Err(e) => failed.push(json!({"name": n, "error": e})),
        }
    }
    drop(ix);
    // a session the user took out of the list stays out of it at its new path (#720)
    if !add.is_empty() {
        cmds::write(&key, vec![cfg::Change::Removed { vault: key.id.clone(), add, drop: gone }])?;
    }
    Ok(json!({"moved": moved, "failed": failed}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_with_models() -> cfg::Cfg {
        let mut c = cfg::Cfg::default();
        c.endpoints.push(cfg::Endpoint { id: "e1".into(), name: "Local".into(), base: "http://127.0.0.1:9/v1".into() });
        for (id, name) in [("m1", "small"), ("m2", "big")] {
            c.models.push(cfg::ModelEntry { id: id.into(), endpoint: "e1".into(), model: format!("{name}-id"), name: name.into() });
        }
        c.default_model = Some("m2".into());
        c
    }

    /// agent-ux settings steer: a new chat starts in the vault's default mode; anything unknown is
    /// Ask first, and session_new sets the mode only through pmode (in process, never the file)
    #[test]
    fn a_new_chat_starts_in_the_vaults_default_mode_and_unknown_is_ask_first() {
        assert_eq!(new_chat_mode("ask"), ChatMode::Ask);
        assert_eq!(new_chat_mode("read"), ChatMode::ReadOnly);
        assert_eq!(new_chat_mode("edit"), ChatMode::Auto);
        for junk in ["", "auto", "Edit", "everything"] {
            assert_eq!(new_chat_mode(junk), ChatMode::Ask, "{junk:?}");
        }
        let all = include_str!("sess.rs");
        let src = &all[..all.find("#[cfg(test)]").unwrap()];
        let new = &src[src.find("fn agentchat_session_new(").unwrap()..];
        let new = &new[..new.find("\n}\n").unwrap()];
        assert!(new.contains("new_chat_mode(&cmds::stored(&key).vault(&key.id).default_mode)"), "the stored per-vault default, not a page value");
        assert!(new.contains("pmode::modes().set(&key.id, &path, start)"));
        assert!(!new.split(") -> ").next().unwrap().contains("mode"), "no mode argument from the page");
    }

    #[test]
    fn session_paths_are_direct_md_children_of_the_configured_folder() {
        assert_eq!(session_rel("agent", "agent/2026-12-20T19-16-28.md").unwrap(), "agent/2026-12-20T19-16-28.md");
        assert_eq!(session_rel("agent", "/agent/x-2.md").unwrap(), "agent/x-2.md");
        for bad in ["agent/../secret.md", "other/x.md", "agent/sub/x.md", "agent/.hidden.md", "agent/x.txt", "agent/.md", "x.md", "agent/a\\b.md", "agent/c:x.md", "agent/..md"] {
            assert!(session_rel("agent", bad).is_err(), "{bad}");
        }
        assert_eq!(session_rel("a/b", "a/b/s.md").unwrap(), "a/b/s.md");
    }

    #[test]
    fn the_model_is_always_one_of_the_whitelist() {
        let c = cfg_with_models();
        assert_eq!(pick_model(&c, Some("m1"), "big").unwrap().id, "m1", "the picker wins");
        assert!(pick_model(&c, Some("evil"), "").is_err(), "an id outside the list is refused");
        assert_eq!(pick_model(&c, None, "small").unwrap().id, "m1", "the file's model by display name");
        assert_eq!(pick_model(&c, None, "gpt-from-a-synced-file").unwrap().id, "m2", "unknown name: the default");
        assert!(pick_model(&cfg::Cfg::default(), None, "").is_err());
    }

    #[test]
    fn the_prompt_note_mode_falls_back_to_the_default_with_a_warning() {
        let mut c = cfg_with_models();
        c.prompt.text = Some("custom".into());
        assert_eq!(prompt_of(&c, &|_| Err("x".into())), ("custom".to_string(), None));
        c.prompt.note_mode = true;
        c.prompt.note = "agent/SYSTEM.md".into();
        assert_eq!(prompt_of(&c, &|n| Ok(format!("from {n}"))).0, "from agent/SYSTEM.md");
        let (t, w) = prompt_of(&c, &|_| Err("no such file".into()));
        assert_eq!(t, cfg::DEFAULT_PROMPT);
        assert!(w.unwrap().contains("agent/SYSTEM.md"));
    }

    #[test]
    fn a_continued_session_sends_system_history_and_the_new_message() {
        let s = md::parse("---\ntitle: t\n---\n\n## User\n\nhi\n\n## Assistant\n\nhello\n");
        let m = messages("SYS", &s, "next");
        let roles: Vec<&str> = m.iter().map(|x| x["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "user"]);
        assert_eq!(m[0]["content"], "SYS");
        assert_eq!(m[3]["content"], "next");
        assert_eq!(sha_hex("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn every_session_command_states_its_gate_checks_the_plugin_and_is_registered() {
        let all = include_str!("sess.rs");
        let src = &all[..all.find("#[cfg(test)]").unwrap()];
        let main = include_str!("../main.rs");
        let reg = &main[main.find("generate_handler![").unwrap()..];
        let mut n = 0;
        for (i, _) in src.match_indices("#[tauri::command]") {
            let before = &src[..i];
            let comment = &before[before.rfind("/*").expect("a comment before the command")..];
            assert!(comment.contains("gate:"), "no gate stated before {}", &src[i..i + 80]);
            let name = src[i..].split("fn ").nth(1).unwrap().split('(').next().unwrap();
            assert!(reg.contains(&format!("agentchat::sess::{name}")), "{name} is not registered");
            let body = &src[i..];
            let head = &body[..body.find("\n}\n").unwrap()];
            assert!(head.contains("cmds::require_on(&p)?;"), "{name} must check the core plugin switch");
            n += 1;
        }
        assert_eq!(n, 10);
        assert!(!src.contains("GrantAdd"), "no grant from a session command");
    }

    /// agent-ux item 3: the list status — this process wins over a stale file status
    #[test]
    fn the_list_status_is_waiting_running_error_or_idle() {
        assert_eq!(status_of("idle", true, 1), "waiting");
        assert_eq!(status_of("running", true, 0), "running");
        assert_eq!(status_of("error", false, 0), "error");
        assert_eq!(status_of("running", false, 0), "idle", "a file saying running with no run here");
        assert_eq!(status_of("waiting", false, 0), "idle", "a file cannot fake a pending permission");
        assert_eq!(status_of("", false, 0), "idle");
    }

    /// #720: a removed session is not listed (after a restart either: the paths come from the
    /// config), a running one always is
    #[test]
    fn a_removed_session_is_out_of_the_list_unless_it_runs() {
        let removed = vec!["agent/a.md".to_string()];
        assert!(!listed("agent/a.md", &removed, &[]));
        assert!(listed("agent/b.md", &removed, &[]));
        assert!(listed("agent/a.md", &removed, &["agent/a.md".to_string()]), "running: never unseen");
        assert!(listed("agent/a.md", &[], &[]));
    }

    #[test]
    fn a_removal_drops_the_entries_whose_file_is_gone() {
        let removed = vec!["agent/here.md".to_string(), "agent/gone.md".to_string()];
        let c = removal("v1", "agent/a.md", &removed, &|r| r != "agent/gone.md");
        assert_eq!(c, cfg::Change::Removed { vault: "v1".into(), add: vec!["agent/a.md".into()], drop: vec!["agent/gone.md".into()] });
    }

    /// agent-ux items 2 + 4 + 6: the new commands keep their guards in the source
    #[test]
    fn rename_delete_and_mode_keep_their_guards() {
        let all = include_str!("sess.rs");
        let src = &all[..all.find("#[cfg(test)]").unwrap()];
        let body = |name: &str| {
            let i = src.find(&format!("fn {name}(")).unwrap();
            &src[i..i + src[i..].find("\n}\n").unwrap()]
        };
        let del = body("agentchat_session_delete");
        for need in ["session_rel(", "is_file(&p, &rel)", "w.close()", "RUNS.cancel(&rel)", "drop_session(&key.id, &rel)", "cmds::write("] {
            assert!(del.contains(need), "delete lacks {need}");
        }
        let at = |s: &str| del.find(s).unwrap();
        assert!(at("RUNS.cancel(&rel)") < at("w.close()") && at("w.close()") < at("cmds::write("), "stopped, then closed, then out of the list");
        // #720: the transcript stays: nothing here can move, delete or rewrite a file
        for never in ["delete_note_in", "move_note_in", "fs::", "Store::save", "vaultfs::", "trash"] {
            assert!(!del.contains(never), "the removal of a session touches its file: {never}");
        }
        let ren = body("agentchat_session_rename");
        assert!(ren.contains("session_rel(") && ren.contains("md::clean_title(") && !ren.contains("move_note_in") && !ren.contains("fs::rename"), "rename touches the title only");
        let mode = body("agentchat_session_mode");
        assert!(mode.contains("needs_consent(to) && !cmds::confirm("), "Auto edit needs the native consent");
        assert!(!mode.contains("cmds::write(") && !mode.contains("Store::save"), "a mode is never stored in config or the file");
        assert!(auto_lines("agent/x.md").iter().any(|l| l.contains("agent/x.md")));
    }
}
