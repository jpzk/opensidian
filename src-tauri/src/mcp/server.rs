// SPDX-License-Identifier: GPL-3.0-or-later
/* Agent access lifecycle (design/mcp-design.md §2/§3/§9, mcp-core/README.md "How the app will
   call it"): the socket server of THIS process's one vault.

   - `apply(access)` is the only switch: access on -> bind <sock dir>/mcp-<id12>.sock (and try
     the default mcp.sock: the first process wins), off -> stop accepting, close every session
     with "access disabled by user", remove the sockets. A policy change while on goes to every
     session at once (tools/list_changed) and is in force for the next call.
   - Each connection gets a worker thread: the peer uid check first (another user is dropped
     before a byte is read), then either ONE claim line (`opensidian claim`, answered
     {"ok":true} only for a file inside this vault) or an MCP session.
   - An MCP session is asked for through the native AgentConnect question when its
     `initialize` arrives: the self-reported client name, a best-effort parent process, the
     vault and the mode. Deny (the default) answers the initialize with an error and closes.
     On Allow the connection gets a random token, kept in memory only, for its lifetime: the
     key of the session (inbox, proposals, revoke). Nothing is remembered per client name —
     names are claims.
   - Every tools/call lands in the activity log (and the `events` sink: the UI's feed).

   No tauri here: the question (`Asker`) and the UI events (`Events`) are injected, so the
   tests drive real sockets. Production passes consent::ask_sync and the window's emit. */
use super::bridge::{ClaimReq, CLAIM_KEY};
use super::cfg::Access;
use super::host::{vault_rel, AppHost, Shared};
use super::sock;
use crate::consent;
use crate::index::Index;
use opensidian_mcp_core::exec::{VaultState, VaultTools};
use opensidian_mcp_core::policy::Policy;
use opensidian_mcp_core::protocol::{error_response, Server};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// the native question; production = consent::ask_sync on the vault's window
pub type Asker = Arc<dyn Fn(consent::Kind, consent::Question) -> bool + Send + Sync>;
/// UI events (name, payload); production = the window's emit
pub type Events = Arc<dyn Fn(&str, &Value) + Send + Sync>;

/// the longest line a client may send (a note_edit of a big note fits)
pub const LINE_MAX: u64 = 16 * 1024 * 1024;
/// activity entries kept for the feed
pub const ACTIVITY_MAX: usize = 500;
/// JSON-RPC error code of a connection the user did not allow
pub const DENIED: i64 = -32001;
pub const DENIED_MSG: &str = "the user did not allow this connection in opensidian";
pub const DISABLED_MSG: &str = "access disabled by user";
/// the event names the UI listens for
pub const EV_ACTIVITY: &str = "agent:activity";
pub const EV_SESSIONS: &str = "agent:sessions";

pub struct Conf {
    pub root: PathBuf,
    pub vault_id: String,
    pub sock_dir: PathBuf,
    pub uid: u32,
    pub ask: Asker,
    pub events: Events,
    /// `<app data>/provenance/<vault id>/` (next to File recovery's history/): the
    /// proposal store and the provenance overlays are kept here; None = not kept
    pub state_dir: Option<PathBuf>,
}

/// the file in `Conf::state_dir` (mcp-core `VaultState::to_json`)
pub const STATE_FILE: &str = "state.json";
/// `<app data>/provenance/<vault id>/` for a vault id (filehist::vault_id)
pub fn state_dir(app_data: &Path, vault_id: &str) -> PathBuf {
    app_data.join("provenance").join(vault_id)
}

/// the saved vault state, if any; a missing, unreadable or bad file = a fresh state
/// (logged: the overlays are a convenience, never a reason not to start)
fn load_state(dir: &Path) -> VaultTools {
    let f = dir.join(STATE_FILE);
    let text = match std::fs::read_to_string(&f) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return VaultTools::new(),
        Err(e) => {
            eprintln!("[agent] state {}: {e}; starting fresh", f.display());
            return VaultTools::new();
        }
    };
    match serde_json::from_str::<Value>(&text).map_err(|e| e.to_string()).and_then(|v| VaultState::from_json(&v)) {
        Ok(st) => VaultTools::with_state(st),
        Err(e) => {
            eprintln!("[agent] state {}: {e}; starting fresh", f.display());
            VaultTools::new()
        }
    }
}

/// write `body` to dir/STATE_FILE: private dir (0700), temp file 0600, rename
fn write_state(dir: &Path, body: &str) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    sock::ensure_private_dir(dir, sock::uid())?;
    let tmp = dir.join(format!(".{STATE_FILE}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    f.write_all(body.as_bytes()).and_then(|_| f.sync_all()).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, dir.join(STATE_FILE)).map_err(|e| format!("{}: {e}", dir.display()))
}

struct Sess {
    id: u64,
    client: String,
    hint: Option<String>,
    since_ms: u64,
    last: Option<String>,
    /// a clone of the connection: shutdown() ends the worker's read
    conn: UnixStream,
    out: Arc<Mutex<UnixStream>>,
    ready: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    on: bool,
    policy: Policy,
    gen: u64,
    /// (socket path, the accept loop's stop flag)
    socks: Vec<(PathBuf, Arc<AtomicBool>)>,
    /// by token
    sessions: BTreeMap<String, Sess>,
    activity: VecDeque<Value>,
    next_id: u64,
}

pub struct Runtime {
    pub conf: Conf,
    pub index: Arc<Mutex<Index>>,
    pub shared: Arc<Shared>,
    pub tools: VaultTools,
    st: Mutex<State>,
    /// the last state written (a save that would not change the file is skipped)
    saved: Mutex<String>,
}

fn now_ms() -> u64 {
    crate::filehist::now_ms()
}

fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// a fresh per-connection token (128 random bits, hex)
fn token() -> Option<String> {
    let mut b = [0u8; 16];
    crate::vaultfs::os_random(&mut b).ok()?;
    Some(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// one line of at most LINE_MAX bytes; Ok(None) = EOF; an over-long line is an error
fn read_line(r: &mut BufReader<UnixStream>) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    let n = r.by_ref().take(LINE_MAX + 1).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() as u64 > LINE_MAX {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "line too long"));
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

fn send(out: &Mutex<UnixStream>, lines: &[String]) -> bool {
    let mut w = out.lock().unwrap_or_else(|e| e.into_inner());
    for l in lines {
        if w.write_all(l.as_bytes()).and_then(|_| w.write_all(b"\n")).is_err() {
            return false;
        }
    }
    w.flush().is_ok()
}

impl Runtime {
    pub fn new(conf: Conf, index: Arc<Mutex<Index>>, shared: Arc<Shared>) -> Arc<Runtime> {
        let tools = conf.state_dir.as_deref().map(load_state).unwrap_or_default();
        let saved = Mutex::new(tools.state().to_json().to_string());
        Arc::new(Runtime { conf, index, shared, tools, st: Mutex::new(State::default()), saved })
    }

    /// keep the proposal store and the overlays (best effort, like File recovery:
    /// a failure is logged, never returned to the call that changed them)
    pub fn save_state(&self) {
        let Some(dir) = self.conf.state_dir.as_deref() else { return };
        let body = self.tools.state().to_json().to_string();
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        if *saved == body {
            return;
        }
        match write_state(dir, &body) {
            Ok(()) => *saved = body,
            Err(e) => eprintln!("[agent] state not kept: {e}"),
        }
    }

    fn st(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_on(&self) -> bool {
        self.st().on
    }

    /// the socket paths being served now
    pub fn sockets(&self) -> Vec<PathBuf> {
        self.st().socks.iter().map(|(p, _)| p.clone()).collect()
    }

    /// THE switch: bring the runtime in line with the stored settings. Off closes everything
    /// at once; on binds (Err = could not serve: the reason, nothing left half bound); a
    /// policy change while on reaches every session now.
    pub fn apply(self: &Arc<Self>, access: &Access) -> Result<(), String> {
        if !access.enabled {
            self.stop();
            return Ok(());
        }
        let policy = access.policy(&self.conf.vault_id);
        let was_on = self.st().on;
        if !was_on {
            self.start(policy)?;
            return Ok(());
        }
        self.set_policy(policy);
        Ok(())
    }

    fn start(self: &Arc<Self>, policy: Policy) -> Result<(), String> {
        sock::ensure_private_dir(&self.conf.sock_dir, self.conf.uid)?;
        let own = self.conf.sock_dir.join(sock::sock_name(Some(&self.conf.vault_id)));
        let l = sock::bind(&own, self.conf.uid)?;
        let mut st = self.st();
        st.on = true;
        st.policy = policy;
        st.gen += 1;
        st.socks.push((own.clone(), self.accept_loop(l)));
        let def = self.conf.sock_dir.join(sock::SOCK_NAME);
        match sock::bind(&def, self.conf.uid) {
            Ok(l) => {
                let f = self.accept_loop(l);
                st.socks.push((def, f));
            }
            Err(e) => eprintln!("[agent] default socket not taken: {e}"),
        }
        eprintln!("[agent] serving {}", st.socks.iter().map(|(p, _)| p.display().to_string()).collect::<Vec<_>>().join(", "));
        drop(st);
        self.emit_sessions();
        Ok(())
    }

    fn accept_loop(self: &Arc<Self>, l: UnixListener) -> Arc<AtomicBool> {
        let stop = Arc::new(AtomicBool::new(false));
        let (rt, flag) = (Arc::clone(self), Arc::clone(&stop));
        let _ = std::thread::Builder::new().name("agent-accept".into()).spawn(move || {
            for c in l.incoming() {
                if flag.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(c) = c else { continue };
                let rt = Arc::clone(&rt);
                let _ = std::thread::Builder::new().name("agent-conn".into()).spawn(move || rt.serve(c));
            }
        });
        stop
    }

    /// access off: stop accepting, close every session with DISABLED_MSG, remove the sockets
    pub fn stop(&self) {
        let (socks, sessions) = {
            let mut st = self.st();
            if !st.on {
                return;
            }
            st.on = false;
            st.gen += 1;
            (std::mem::take(&mut st.socks), std::mem::take(&mut st.sessions))
        };
        for (p, flag) in socks {
            flag.store(true, Ordering::SeqCst);
            let _ = UnixStream::connect(&p); // wakes the accept loop, which sees the flag
            let _ = std::fs::remove_file(&p);
        }
        let note = opensidian_mcp_core::protocol::notification("notifications/message", json!({"level": "warning", "data": DISABLED_MSG}));
        for (_, s) in sessions {
            let _ = send(&s.out, &[note.to_string()]);
            let _ = s.conn.shutdown(std::net::Shutdown::Both);
        }
        eprintln!("[agent] stopped: {DISABLED_MSG}");
        self.emit_sessions();
    }

    /// the policy changed: in force for the next call of every session; sessions past
    /// initialize get tools/list_changed when their list changed
    fn set_policy(&self, policy: Policy) {
        let mut st = self.st();
        let changed = policy.allowed_tools() != st.policy.allowed_tools();
        st.policy = policy;
        st.gen += 1;
        if changed {
            let n = opensidian_mcp_core::protocol::tools_list_changed().to_string();
            for s in st.sessions.values() {
                if s.ready.load(Ordering::SeqCst) {
                    let _ = send(&s.out, std::slice::from_ref(&n));
                }
            }
        }
    }

    /// end one session (the Settings page's revoke); false = no such session
    pub fn revoke(&self, id: u64) -> bool {
        let s = {
            let mut st = self.st();
            let Some(t) = st.sessions.iter().find(|(_, s)| s.id == id).map(|(t, _)| t.clone()) else { return false };
            st.sessions.remove(&t)
        };
        if let Some(s) = s {
            let _ = s.conn.shutdown(std::net::Shutdown::Both);
            eprintln!("[agent] revoked session {id} ({})", s.client);
        }
        self.emit_sessions();
        true
    }

    /// the connected clients for the Settings page / the title suffix
    pub fn clients(&self) -> Vec<Value> {
        self.st()
            .sessions
            .values()
            .map(|s| json!({"id": s.id, "client": s.client, "hint": s.hint, "since": s.since_ms, "last": s.last}))
            .collect()
    }

    /// the activity log, oldest first
    pub fn activity(&self) -> Vec<Value> {
        self.st().activity.iter().cloned().collect()
    }

    fn emit_sessions(&self) {
        let v = json!({"on": self.is_on(), "clients": self.clients()});
        (self.conf.events)(EV_SESSIONS, &v);
    }

    fn record(&self, token: &str, entry: Value) {
        {
            let mut st = self.st();
            if let Some(s) = st.sessions.get_mut(token) {
                s.last = entry["tool"].as_str().map(str::to_string);
            }
            st.activity.push_back(entry.clone());
            while st.activity.len() > ACTIVITY_MAX {
                st.activity.pop_front();
            }
        }
        (self.conf.events)(EV_ACTIVITY, &entry);
    }

    /// a claim (socket line or spool): Some(status) when the file is inside this vault
    pub fn claim(&self, req: &ClaimReq) -> Option<&'static str> {
        let p = vault_rel(&self.conf.root, Path::new(&req.path))?;
        let hash = req.hash.trim().to_ascii_lowercase();
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        use opensidian_mcp_core::host::Host;
        let host = AppHost::new(self.conf.root.clone(), Arc::clone(&self.index), Arc::clone(&self.shared));
        let current = host.read_text(&p).ok();
        let claim = opensidian_mcp_core::provenance::Claim {
            id: String::new(),
            path: p.as_string(),
            content_hash: hash,
            ranges: None,
            client: format!("{} (self-reported)", clean(&req.client, super::bridge::CLIENT_MAX)),
            session: "cli".into(),
            note: req.note.as_deref().map(|n| clean(n, super::bridge::NOTE_MAX)),
            at_ms: req.at_ms,
        };
        let (id, status) = self.tools.state().submit_claim(&p, current.as_deref(), claim, now_ms());
        eprintln!("[agent] claim {id} {}: {}", p.as_string(), status.as_str());
        self.save_state();
        Some(status.as_str())
    }

    /// on start: every spooled claim for this vault is submitted and its file removed
    /// (claims for other vaults stay for their own process)
    pub fn ingest_spool(&self, spool_dir: &Path) -> usize {
        let mut n = 0;
        for (f, req) in super::bridge::read_spool(spool_dir) {
            if self.claim(&req).is_some() {
                let _ = std::fs::remove_file(&f);
                n += 1;
            }
        }
        n
    }

    /// one connection, on its own thread
    fn serve(self: Arc<Self>, c: UnixStream) {
        let pid = match sock::peer_check(&c, self.conf.uid) {
            Ok(pid) => pid,
            Err(e) => return eprintln!("[agent] {e}"),
        };
        let _ = c.set_write_timeout(Some(std::time::Duration::from_secs(30)));
        let (Ok(rd), Ok(wr)) = (c.try_clone(), c.try_clone()) else { return };
        let out = Arc::new(Mutex::new(wr));
        let mut r = BufReader::new(rd);
        let first = match read_line(&mut r) {
            Ok(Some(l)) => l,
            _ => return,
        };
        let v: Value = serde_json::from_str(first.trim()).unwrap_or(Value::Null);
        if let Some(cl) = v.get(CLAIM_KEY) {
            let ok = serde_json::from_value::<ClaimReq>(cl.clone()).ok().and_then(|req| self.claim(&req));
            let _ = send(&out, &[json!({"ok": ok.is_some(), "status": ok}).to_string()]);
            return;
        }
        self.session(c, r, out, pid, first);
    }

    fn session(self: &Arc<Self>, conn: UnixStream, mut r: BufReader<UnixStream>, out: Arc<Mutex<UnixStream>>, pid: Option<u32>, first: String) {
        let hint = sock::parent_hint(pid);
        let ready = Arc::new(AtomicBool::new(false));
        let (mut server, mut gen) = {
            let st = self.st();
            (Server::for_vault("pending", st.policy.clone(), self.tools.clone()), st.gen)
        };
        let mut host = AppHost::new(self.conf.root.clone(), Arc::clone(&self.index), Arc::clone(&self.shared));
        let mut token: Option<String> = None;
        let mut client = String::from("unknown");
        let mut line = Some(first);
        while let Some(l) = line.take() {
            let msg: Value = serde_json::from_str(l.trim()).unwrap_or(Value::Null);
            let method = msg["method"].as_str().unwrap_or("");
            if token.is_none() && method == "initialize" && msg.get("id").is_some() {
                client = clean(msg["params"]["clientInfo"]["name"].as_str().unwrap_or("unknown"), 64);
                match self.admit(&client, hint.as_deref(), &conn, &out, &ready) {
                    Some(t) => {
                        server.session = t.clone();
                        token = Some(t);
                    }
                    None => {
                        let _ = send(&out, &[error_response(&msg["id"], DENIED, DENIED_MSG).to_string()]);
                        break;
                    }
                }
            }
            // the settings may have changed since the last line: in force for this one
            {
                let st = self.st();
                if !st.on {
                    break;
                }
                if st.gen != gen {
                    gen = st.gen;
                    server.set_policy(st.policy.clone()); // list_changed went out from set_policy
                }
            }
            let tool = (method == "tools/call").then(|| clean(msg["params"]["name"].as_str().unwrap_or("?"), 64));
            let t0 = now_ms();
            let lines = server.handle_line(&mut host, &l);
            if token.is_some() && server.phase != opensidian_mcp_core::protocol::Phase::New {
                ready.store(true, Ordering::SeqCst);
            }
            if let (Some(tool), Some(t)) = (&tool, &token) {
                let res = lines.iter().filter_map(|x| serde_json::from_str::<Value>(x).ok()).find(|x| x.get("id") == msg.get("id"));
                let err = res.as_ref().and_then(|x| {
                    if x["result"]["isError"] == Value::Bool(true) {
                        Some(x["result"]["content"][0]["text"].as_str().unwrap_or("error").chars().take(200).collect::<String>())
                    } else {
                        x["error"]["message"].as_str().map(str::to_string)
                    }
                });
                self.record(
                    t,
                    json!({"at": t0, "ms": now_ms().saturating_sub(t0), "client": client, "tool": tool, "ok": err.is_none(), "error": err}),
                );
            }
            if tool.is_some() {
                self.save_state();
            }
            if !send(&out, &lines) {
                break;
            }
            line = match read_line(&mut r) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("[agent] connection closed: {e}");
                    None
                }
            };
        }
        server.close();
        if let Some(t) = token {
            let gone = self.st().sessions.remove(&t);
            if let Some(s) = gone {
                eprintln!("[agent] session {} ({}) ended", s.id, s.client);
                self.emit_sessions();
            }
        }
        let _ = conn.shutdown(std::net::Shutdown::Both);
    }

    /// the native AgentConnect question; Allow -> a token, the session registered
    fn admit(&self, client: &str, hint: Option<&str>, conn: &UnixStream, out: &Arc<Mutex<UnixStream>>, ready: &Arc<AtomicBool>) -> Option<String> {
        let mode = { self.st().policy.mode };
        let q = consent::agent_connect_question(client, hint, &self.conf.root.to_string_lossy(), mode.as_str());
        if !(self.conf.ask)(consent::Kind::AgentConnect, q) {
            eprintln!("[agent] connection of {client:?} (self-reported) denied");
            return None;
        }
        let t = token()?;
        let conn = conn.try_clone().ok()?;
        {
            let mut st = self.st();
            // switched off while the question was up: nothing to admit to
            if !st.on {
                return None;
            }
            st.next_id += 1;
            let id = st.next_id;
            st.sessions.insert(
                t.clone(),
                Sess { id, client: client.to_string(), hint: hint.map(str::to_string), since_ms: now_ms(), last: None, conn, out: Arc::clone(out), ready: Arc::clone(ready) },
            );
        }
        eprintln!("[agent] connection of {client:?} (self-reported) allowed");
        self.emit_sessions();
        Some(t)
    }
}

/// the process's runtime (one vault per process): set once the vault is bound
pub static RUNTIME: std::sync::OnceLock<Arc<Runtime>> = std::sync::OnceLock::new();

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    struct T {
        rt: Arc<Runtime>,
        root: PathBuf,
        dir: PathBuf,
        asked: Arc<Mutex<Vec<String>>>,
        events: Arc<Mutex<Vec<(String, Value)>>>,
    }

    fn base(tag: &str) -> PathBuf {
        PathBuf::from("/tmp").join(format!("osv-{tag}-{}", std::process::id()))
    }

    fn setup(tag: &str, allow: bool) -> T {
        let base = base(tag);
        let _ = fs::remove_dir_all(&base);
        let root = base.join("vault");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join("A.md"), "# A\n\napples\n").unwrap();
        start(tag, allow)
    }

    /// a Runtime on the vault and app data of `tag` as they are (a restart)
    fn start(tag: &str, allow: bool) -> T {
        let base = base(tag);
        let root = base.join("vault").canonicalize().unwrap();
        let dir = base.join("s");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let (a, e) = (Arc::clone(&asked), Arc::clone(&events));
        let conf = Conf {
            root: root.clone(),
            vault_id: crate::filehist::vault_id(&root),
            sock_dir: dir.clone(),
            uid: sock::uid(),
            ask: Arc::new(move |k, q: consent::Question| {
                a.lock().unwrap().push(format!("{k:?}: {}", q.body()));
                allow
            }),
            events: Arc::new(move |n: &str, v: &Value| e.lock().unwrap().push((n.to_string(), v.clone()))),
            state_dir: Some(state_dir(&base.join("data"), &crate::filehist::vault_id(&root))),
        };
        let rt = Runtime::new(conf, Arc::new(Mutex::new(Index::build(&root))), Arc::new(Shared::default()));
        T { rt, root, dir, asked, events }
    }

    fn access(t: &T, on: bool, mode: &str) -> Access {
        Access::from_cfg(&json!({"agentAccess": {"enabled": on, "vaults": {t.rt.conf.vault_id.clone(): {"mode": mode}}}}))
    }

    struct C {
        w: UnixStream,
        r: BufReader<UnixStream>,
    }

    impl C {
        fn open(t: &T) -> C {
            let s = UnixStream::connect(&t.rt.sockets()[0]).unwrap();
            s.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
            C { w: s.try_clone().unwrap(), r: BufReader::new(s) }
        }
        fn send(&mut self, v: Value) {
            let _ = self.w.write_all((v.to_string() + "\n").as_bytes()); // the server may have closed
        }
        fn recv(&mut self) -> Option<Value> {
            let mut l = String::new();
            match self.r.read_line(&mut l) {
                Ok(0) | Err(_) => None,
                Ok(_) => Some(serde_json::from_str(&l).unwrap()),
            }
        }
        fn init(&mut self) -> Value {
            self.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"Codex","version":"1"}}}));
            let v = self.recv().unwrap();
            self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
            v
        }
    }

    #[test]
    fn mcp_server_serves_0600_sockets_in_a_0700_dir_and_off_closes_everything() {
        let t = setup("life", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        assert_eq!(fs::metadata(&t.dir).unwrap().permissions().mode() & 0o777, 0o700);
        let socks = t.rt.sockets();
        assert!(!socks.is_empty());
        for s in &socks {
            assert_eq!(fs::metadata(s).unwrap().permissions().mode() & 0o777, 0o600, "{}", s.display());
        }
        let mut c = C::open(&t);
        let init = c.init();
        assert!(init["result"]["protocolVersion"].is_string(), "{init}");
        c.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
        let l = c.recv().unwrap();
        assert_eq!(l["result"]["tools"].as_array().unwrap().len(), 20, "Suggest mode lists 20 tools");
        assert_eq!(t.rt.clients().len(), 1);
        // a refused call names its mode, and lands in the activity log
        c.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"note_edit","arguments":{"path":"A.md","base_hash":"x","edits":[]}}}));
        let r = c.recv().unwrap();
        assert_eq!(r["result"]["isError"], true, "{r}");
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("needs Edit mode"), "{r}");
        let act = t.rt.activity();
        assert_eq!(act.last().unwrap()["tool"], "note_edit");
        assert_eq!(act.last().unwrap()["ok"], false);
        assert!(t.events.lock().unwrap().iter().any(|(n, _)| n == EV_ACTIVITY));
        // lowering the mode reaches the live session at once
        t.rt.apply(&access(&t, true, "read")).unwrap();
        assert_eq!(c.recv().unwrap()["method"], "notifications/tools/list_changed");
        c.send(json!({"jsonrpc":"2.0","id":4,"method":"tools/list"}));
        let n = c.recv().unwrap()["result"]["tools"].as_array().unwrap().len();
        assert!(n < 20, "read mode lists fewer tools ({n})");
        // off: the session is told and closed, the sockets are gone
        t.rt.apply(&access(&t, false, "read")).unwrap();
        let bye = c.recv().unwrap();
        assert_eq!(bye["params"]["data"], DISABLED_MSG);
        assert!(c.recv().is_none(), "the connection is closed");
        for s in &socks {
            assert!(fs::symlink_metadata(s).is_err(), "{} removed", s.display());
        }
        assert!(t.rt.clients().is_empty());
        assert!(!t.rt.is_on());
    }

    #[test]
    fn mcp_server_connect_needs_the_consent_answer_and_marks_the_name_self_reported() {
        let t = setup("deny", false);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        let mut c = C::open(&t);
        // before initialize nothing is asked and no tool runs
        c.send(json!({"jsonrpc":"2.0","id":0,"method":"tools/list"}));
        assert!(c.recv().unwrap()["error"].is_object());
        assert!(t.asked.lock().unwrap().is_empty());
        let r = c.init();
        assert_eq!(r["error"]["code"], DENIED, "{r}");
        assert!(c.recv().is_none(), "a denied connection is closed");
        let asked = t.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 1);
        assert!(asked[0].starts_with("AgentConnect"), "{asked:?}");
        assert!(asked[0].contains("(self-reported)"), "{asked:?}");
        assert!(t.rt.clients().is_empty());
        t.rt.stop();
    }

    #[test]
    fn mcp_server_revoke_ends_one_session() {
        let t = setup("revoke", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        let mut c = C::open(&t);
        c.init();
        let id = t.rt.clients()[0]["id"].as_u64().unwrap();
        assert!(t.rt.revoke(id));
        assert!(c.recv().is_none());
        assert!(t.rt.clients().is_empty());
        assert!(t.rt.is_on(), "revoke leaves access on");
        t.rt.stop();
    }

    fn req(path: &Path, text: &[u8]) -> ClaimReq {
        ClaimReq { path: path.to_string_lossy().into(), hash: super::super::bridge::sha256_hex(text), client: "hook".into(), note: None, at_ms: now_ms() }
    }

    #[test]
    fn mcp_server_answers_claim_lines_for_its_own_vault_only() {
        let t = setup("claim", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        let ours = req(&t.root.join("A.md"), b"# A\n\napples\n");
        let theirs = req(Path::new("/etc/hostname"), b"x");
        for (r, ok) in [(ours, true), (theirs, false)] {
            let mut c = C::open(&t);
            c.send(json!({ CLAIM_KEY: r }));
            assert_eq!(c.recv().unwrap()["ok"], ok);
            assert!(c.recv().is_none(), "one line, then closed");
        }
        assert!(t.asked.lock().unwrap().is_empty(), "a claim is no session: nothing asked");
        assert_eq!(t.rt.tools.state().claims.pending().len(), 1);
        t.rt.stop();
    }

    #[test]
    fn mcp_server_ingests_the_spool_for_its_vault_and_leaves_others() {
        let t = setup("spool", true);
        let spool = t.dir.with_file_name("spool");
        let mine = super::super::bridge::spool(&req(&t.root.join("A.md"), b"# A\n\napples\n"), &spool).unwrap();
        let other = super::super::bridge::spool(&req(Path::new("/elsewhere/N.md"), b"n"), &spool).unwrap();
        assert_eq!(t.rt.ingest_spool(&spool), 1);
        assert!(!mine.exists());
        assert!(other.exists());
        assert_eq!(t.rt.tools.state().claims.pending().len(), 1);
    }

    #[test]
    fn mcp_server_proposals_and_provenance_survive_a_restart() {
        let t = setup("keep", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        let before = fs::read(t.root.join("A.md")).unwrap();
        let mut c = C::open(&t);
        c.init();
        let h = super::super::bridge::sha256_hex(&before);
        c.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"note_propose_edit","arguments":{
            "path":"A.md","base_hash":h,"rationale":"r","hunks":[{"old_text":"apples","new_text":"pears","mode":"replace"}]}}}));
        let r = c.recv().unwrap();
        assert_ne!(r["result"]["isError"], true, "{r}");
        let id = r["result"]["structuredContent"]["proposal_id"].as_str().map(str::to_string)
            .or_else(|| serde_json::from_str::<Value>(r["result"]["content"][0]["text"].as_str().unwrap()).ok()
                .and_then(|v| v["proposal_id"].as_str().map(str::to_string)))
            .expect("a proposal id");
        t.rt.stop();
        // kept outside the vault, private, under <app data>/provenance/<vault id>/
        let dir = state_dir(&base("keep").join("data"), &t.rt.conf.vault_id);
        let f = dir.join(STATE_FILE);
        assert_eq!(fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert!(!t.root.join("provenance").exists());
        assert_eq!(fs::read(t.root.join("A.md")).unwrap(), before, "a proposal never writes");
        // a new process on the same vault still has the proposal
        let t2 = start("keep", true);
        let st = t2.rt.tools.state().to_json();
        let props = st["proposals"]["proposals"].as_array().unwrap();
        assert_eq!(props.len(), 1, "{st}");
        assert_eq!(props[0]["id"], id.as_str());
        // a broken file is logged and the runtime starts fresh, it never blocks the start
        fs::write(&f, "{not json").unwrap();
        let t3 = start("keep", true);
        assert!(t3.rt.tools.state().to_json()["proposals"]["proposals"].as_array().unwrap().is_empty());
    }
}
