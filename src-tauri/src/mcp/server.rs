// SPDX-License-Identifier: GPL-3.0-or-later
/* Agent access lifecycle (design/mcp-design.md §2/§3/§9, mcp-core/README.md "How the app will
   call it"): the socket server of THIS process's one vault.

   - `apply(access)` is the only switch: access on -> bind <sock dir>/mcp-<id12>.sock (and try
     the default mcp.sock: the first process wins), off -> stop accepting, close every session
     with "access disabled by user", remove the sockets. A policy change while on goes to every
     session at once (tools/list_changed) and is in force for the next call.
   - Each connection gets a worker thread (at most SOCK_CONNS, its first line short and soon):
     the peer uid check first (another user is dropped
     before a byte is read), then either ONE claim line (`opensidian claim`, answered
     {"ok":true} only while access is on, for a file inside this vault, with the claim token
     of a live session, from a process that session's agent program started: ClaimTok; shown
     as "claimed (unverified)" and logged in the activity feed with the sending process) or an
     MCP session.
   - An MCP session is asked for through the native AgentConnect question when its
     `initialize` arrives: the self-reported client name, a best-effort parent process, the
     vault and the mode. Deny (the default) answers the initialize with an error and closes.
     On Allow the connection gets a random token, kept in memory only, for its lifetime: the
     key of the session (inbox, proposals, revoke). Nothing is remembered per client name —
     names are claims. Connection questions have their own lane (consent::place_for), bounded
     here (Lane): CONNECT_OPEN up at once per vault, one per client (name + program) at a
     time, CONNECT_PER_CLIENT / CONNECT_PER_MIN a minute (an Allow does not count); a connection left without a
     question is answered CONNECT_BUSY (try again), never a No.
   - Every tools/call lands in the activity log (and the `events` sink: the UI's feed).
   - TCP (Streamable HTTP, http.rs), per vault, only while the vault is served and its TCP
     switch is on with a token stored: a listener on 127.0.0.1 (+ ::1) or, with the network
     option only, the chosen address. Every request passes the Gate (Host, Origin, bearer
     token) before anything else; an `initialize` then gets the same native AgentConnect
     question (client name + remote address), at most one open and a few a minute per vault.
     Allow = a session id made here (OS RNG), pinned to the remote address; the token is still
     wanted on every request. No server-to-client stream (GET answers 405): list changes are
     seen on the next tools/list.

   No tauri here: the question (`Asker`) and the UI events (`Events`) are injected, so the
   tests drive real sockets. Production passes consent::ask_sync and the window's emit. */
use super::bridge::{ClaimReq, CLAIM_KEY};
use super::cfg::{Access, Key, Tcp};
use super::host::{vault_rel, AppHost, Shared};
use super::http::{self, Budget, Gate, PreAuth, PreAuthSlot, Request, Slot, Slots, Timed, LIMITS};
use super::sock;
use crate::consent;
use crate::index::Index;
use opensidian_mcp_core::exec::{VaultState, VaultTools};
use opensidian_mcp_core::names::{shown_name, NAME_MAX};
use opensidian_mcp_core::policy::Policy;
use opensidian_mcp_core::protocol::{error_response, Decision, DeniedCall, DeniedHook, Server};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

/// the native question; production = consent::ask_sync on the vault's window
pub type Asker = Arc<dyn Fn(consent::Kind, consent::Question) -> bool + Send + Sync>;
/// UI events (name, payload); production = the window's emit
pub type Events = Arc<dyn Fn(&str, &Value) + Send + Sync>;
/// the denied-call question (mcp::denied); production = consent::ask_denied_sync on the window
pub type DeniedAsker = Arc<dyn Fn(consent::Question) -> super::denied::Reply + Send + Sync>;
/// write what a denied-call answer stores (Allow always, Always deny) through the one config
/// writer and bring the runtime in line; production = cfgstore + agent_sync
pub type Persist = Arc<dyn Fn(Vec<super::cfg::Change>) -> Result<(), String> + Send + Sync>;

/// the longest line a client may send (a note_edit of a big note fits)
pub const LINE_MAX: u64 = 16 * 1024 * 1024;
/// open socket connections per vault, each one worker thread (one more is answered BUSY_MSG)
pub const SOCK_CONNS: usize = 32;
pub const BUSY_MSG: &str = "too many agent connections to this vault; try again later";
/// connection questions of one vault on the socket: at most this many up at once ...
pub const CONNECT_OPEN: usize = 2;
/// ... at most this many a minute for one client (its name and program) ...
pub const CONNECT_PER_CLIENT: usize = 3;
/// ... and this many a minute in all; an identical question already up is not asked again
pub const CONNECT_PER_MIN: usize = 12;
/// the answer to an initialize that gets no question (busy, not a No: try again later)
pub const CONNECT_BUSY: i64 = -32002;
pub const CONNECT_BUSY_MSG: &str = "busy: a connection question for this vault is already open or was asked too often; nothing was asked, try again later";
/// a line before the connection is allowed (a claim, an initialize) is at most this long ...
pub const FIRST_LINE_MAX: u64 = 64 * 1024;
/// ... and must arrive whole within this
pub const FIRST_LINE_TIME: Duration = Duration::from_millis(if cfg!(test) { 1500 } else { 10_000 });
/// an allowed session that sends no line for this long is closed
pub const SESSION_IDLE: Duration = Duration::from_secs(8 * 3600);
/// state.json writes: this many at once, then one per STATE_GAP (the last change always lands)
pub const STATE_BURST: u32 = 8;
pub const STATE_GAP: Duration = Duration::from_secs(1);
/// activity entries kept for the feed
pub const ACTIVITY_MAX: usize = 500;
/// the notes (and searches) an "earlier calls" line of the feed names, per session; more are counted
pub const EARLIER_TARGETS: usize = 200;
/// sessions with an "earlier calls" line in the feed; the oldest goes first
pub const EARLIER_MAX: usize = 32;
/// how a claim names its claimer: any program of this user can send one and name itself
pub const CLAIMED: &str = "claimed (unverified)";
/// claims (socket lines and the spool) one vault takes per minute; more are refused
pub const CLAIMS_PER_MIN: usize = 240;
/// JSON-RPC error code of a connection the user did not allow
pub const DENIED: i64 = -32001;
pub const DENIED_MSG: &str = "the user did not allow this connection in opensidian";
pub const DISABLED_MSG: &str = "access disabled by user";
/// the answer to a claim line for a note of this vault that does not come from a connected agent
pub const CLAIM_REFUSED_MSG: &str = "claims for this vault are taken from a connected agent only: connect the agent (and allow it) first, then claim from a process it started";
/// the event names the UI listens for
pub const EV_ACTIVITY: &str = "agent:activity";
pub const EV_SESSIONS: &str = "agent:sessions";

pub struct Conf {
    pub root: PathBuf,
    pub vault_id: String,
    /// the identity of the vault folder (plugins::dir_identity); None = never served
    pub folder: Option<String>,
    pub sock_dir: PathBuf,
    pub uid: u32,
    pub ask: Asker,
    pub ask_denied: DeniedAsker,
    pub persist: Persist,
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
    /// the session's claim token (None where none could be made)
    claim: Option<ClaimTok>,
}

/// the claim token of one allowed socket session: 128 random bits, in memory and in a 0600
/// file in the socket dir named for the agent program (the bridge's parent), where that
/// program's hooks find it (bridge::claim_in). A claim line counts only with it, from a
/// process the agent program started. The file goes with the session.
struct ClaimTok {
    token: String,
    /// the agent program's pid (None where processes cannot be known: no check)
    agent: Option<u32>,
    file: PathBuf,
}

impl ClaimTok {
    /// does a claim from `peer` (the claiming process: itself and its parents) with `token`
    /// come from this session's agent?
    fn admits(&self, token: &str, peer: &[u32]) -> bool {
        same(self.token.as_bytes(), token.as_bytes()) && self.agent.is_none_or(|a| peer.contains(&a))
    }
}

impl Drop for ClaimTok {
    fn drop(&mut self) {
        // a newer session of the same agent may have written its own token there since
        if sock::read_private(&self.file, sock::uid(), 256).is_some_and(|t| t.trim() == self.token) {
            let _ = std::fs::remove_file(&self.file);
        }
    }
}

/// constant-time equality of two tokens
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// what one TCP session runs on: its protocol state and its host (one request at a time)
struct Work {
    server: Server<VaultTools>,
    host: AppHost,
    /// the State::gen its policy was taken at
    gen: u64,
}

/// a TCP (Streamable HTTP) session, keyed by its server-made session id
struct TSess {
    id: u64,
    client: String,
    /// the remote address of the connection that was allowed: the session is pinned to its IP
    remote: SocketAddr,
    since_ms: u64,
    last: Option<String>,
    /// the protocol revision negotiated at initialize (MCP-Protocol-Version must match)
    proto: Option<String>,
    work: Arc<Mutex<Work>>,
    /// the protocol session label (Server::session): the key of its refusal counts
    label: String,
}

/// one accept loop of the TCP listener
struct Accept {
    /// where a connect wakes the blocked accept (the loopback for an unspecified bind)
    wake: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

/// the vault's TCP listener while it is open
struct Listening {
    /// the address bound and the port taken
    bind: IpAddr,
    port: u16,
    addrs: Vec<SocketAddr>,
    /// the checks in force: replaced in place when the token / names / origins change
    gate: Arc<Mutex<Gate>>,
    /// false once closed: a kept-alive connection takes no further request
    live: Arc<AtomicBool>,
    loops: Vec<Accept>,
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
    /// the TCP port, when open
    tcp: Option<Listening>,
    /// TCP sessions by session id
    tsess: BTreeMap<String, TSess>,
    /// the feed: (the session it belongs to, "" = none; the entry), oldest first
    activity: VecDeque<(String, Value)>,
    /// per session: the calls that no longer fit into the feed, summed up
    earlier: BTreeMap<String, Earlier>,
    next_id: u64,
    /// the stored settings as this vault sees them (Access::view), from the last apply: what a
    /// denied-call question offers and extends
    access: Access,
    /// claims taken in the current minute: (minute start, count)
    claims_win: (u64, usize),
    /// claim lines refused for want of a claim token in the current minute (for the feed)
    claims_refused_win: (u64, usize),
}

pub struct Runtime {
    pub conf: Conf,
    pub index: Arc<Mutex<Index>>,
    pub shared: Arc<Shared>,
    pub tools: VaultTools,
    st: Mutex<State>,
    /// the last state written (a save that would not change the file is skipped)
    saved: Mutex<String>,
    /// the pacing of state.json writes (STATE_BURST, then one per STATE_GAP)
    pace: Mutex<Pace>,
    /// socket connections of this vault (SOCK_CONNS)
    sock_slots: Slots,
    /// this runtime, for the thread that writes a paced save a little later
    me: Weak<Runtime>,
    /// connection questions of this vault's socket (CONNECT_OPEN, CONNECT_PER_CLIENT, CONNECT_PER_MIN)
    lane: Mutex<Lane>,
    /// TCP connections of this vault (LIMITS.conns)
    slots: Slots,
    /// TCP connections of this vault that have not shown the token yet (LIMITS.preauth, per peer LIMITS.preauth_per_peer)
    preauth: PreAuth,
    /// TCP connection questions of this vault (one open, LIMITS.consent_per_min a minute)
    budget: Mutex<Budget>,
    /// the rationing of denied-call questions (mcp::denied): one per process, as the runtime
    denied: Mutex<super::denied::Gate>,
}

/// the connection questions of one vault's socket: the clients with a question up now and
/// when each question of the last minute was asked (a client = its name and program)
#[derive(Default)]
struct Lane {
    open: Vec<String>,
    asked: VecDeque<(Instant, String)>,
}

impl Lane {
    /// room for a question of `client` at `now` (taken: give() it back when answered)
    fn take(&mut self, client: &str, now: Instant) -> bool {
        while self.asked.front().is_some_and(|(t, _)| now.saturating_duration_since(*t) >= Duration::from_secs(60)) {
            self.asked.pop_front();
        }
        let theirs = self.asked.iter().filter(|(_, c)| c == client).count();
        if self.open.len() >= CONNECT_OPEN || self.open.iter().any(|c| c == client) || theirs >= CONNECT_PER_CLIENT || self.asked.len() >= CONNECT_PER_MIN {
            return false;
        }
        self.open.push(client.to_string());
        self.asked.push_back((now, client.to_string()));
        true
    }
    fn give(&mut self, client: &str) {
        if let Some(i) = self.open.iter().position(|c| c == client) {
            self.open.remove(i);
        }
    }
    /// the user allowed `client`: that question does not count against its minute (an agent
    /// the user lets in may reconnect; the rates are for questions left or refused)
    fn allowed(&mut self, client: &str) {
        if let Some(i) = self.asked.iter().rposition(|(_, c)| c == client) {
            self.asked.remove(i);
        }
    }
}

/// a place taken from a Lane, given back on drop (the answer, or a panic on the way)
struct LanePlace<'a> {
    lane: &'a Mutex<Lane>,
    client: String,
}

impl Drop for LanePlace<'_> {
    fn drop(&mut self) {
        self.lane.lock().unwrap_or_else(|e| e.into_inner()).give(&self.client);
    }
}

/// what became of an initialize on the socket
enum Admit {
    Allowed(String),
    Denied,
    Busy,
}

/// state.json writes: `left` writes may go now (refilled one per STATE_GAP since `at`, up to
/// STATE_BURST); `later` = a write is already due and will take the state as it is by then
struct Pace {
    left: u32,
    at: Instant,
    later: bool,
}

impl Pace {
    /// Some(wait) = no write now: one is due after `wait` (None if one is already due)
    fn take(&mut self, now: Instant) -> Result<(), Option<Duration>> {
        let gaps = (now.saturating_duration_since(self.at).as_millis() / STATE_GAP.as_millis()) as u32;
        if gaps > 0 {
            self.left = self.left.saturating_add(gaps).min(STATE_BURST);
            self.at = now;
        }
        if self.left > 0 {
            self.left -= 1;
            return Ok(());
        }
        if self.later {
            return Err(None);
        }
        self.later = true;
        Err(Some(STATE_GAP.saturating_sub(now.saturating_duration_since(self.at))))
    }
}

fn now_ms() -> u64 {
    crate::filehist::now_ms()
}

/// the error of a tool call as the activity feed keeps it: plain text, at most 200 characters
/// (it can repeat what the agent sent, a tool name for one)
fn call_error(x: &Value) -> Option<String> {
    let t = if x["result"]["isError"] == Value::Bool(true) {
        x["result"]["content"][0]["text"].as_str().unwrap_or("error")
    } else {
        x["error"]["message"].as_str()?
    };
    Some(shown_name(t, 200))
}

/// what a tool call works on, as the activity feed shows it: the note or folder path, or the
/// search words; plain text, at most 200 characters
fn call_target(msg: &Value) -> Option<String> {
    let a = &msg["params"]["arguments"];
    let t = ["path", "path_prefix", "query"].iter().find_map(|k| a[*k].as_str().filter(|s| !s.is_empty()).map(|s| (*k, s)))?;
    Some(match t {
        ("query", q) => format!("search: {}", shown_name(q, 200)),
        (_, p) => shown_name(p, 200),
    })
}

/// the calls of one session that no longer fit into the feed: counted, with the notes they named
#[derive(Default)]
struct Earlier {
    client: String,
    from: u64,
    to: u64,
    calls: u64,
    refused: u64,
    targets: std::collections::BTreeSet<String>,
    more: u64,
}

impl Earlier {
    fn take(&mut self, e: &Value) {
        let at = e["at"].as_u64().unwrap_or(0);
        if self.calls == 0 {
            self.from = at;
            self.client = e["client"].as_str().unwrap_or("").to_string();
        }
        self.from = self.from.min(at);
        self.to = self.to.max(at);
        self.calls += 1;
        if e["ok"] != Value::Bool(true) {
            self.refused += 1;
        }
        if let Some(t) = e["target"].as_str() {
            if !self.targets.contains(t) {
                if self.targets.len() < EARLIER_TARGETS {
                    self.targets.insert(t.to_string());
                } else {
                    self.more += 1;
                }
            }
        }
    }

    fn line(&self) -> Value {
        json!({"at": self.from, "to": self.to, "ms": 0, "client": self.client, "tool": "earlier", "ok": true,
               "calls": self.calls, "refused": self.refused, "targets": self.targets, "more": self.more})
    }
}

/// the feed is over ACTIVITY_MAX: one entry leaves it. It comes from the session with the most
/// entries (one agent cannot push out another's), a refused or failed call before one that
/// went through; what leaves is summed up in that session's "earlier calls" line, so a note an
/// agent read stays named in the feed however many calls follow
fn feed_trim(st: &mut State) {
    let mut n: BTreeMap<&str, usize> = BTreeMap::new();
    for (k, _) in &st.activity {
        *n.entry(k.as_str()).or_default() += 1;
    }
    let Some(top) = st.activity.iter().map(|(k, _)| k.as_str()).max_by_key(|k| n[*k]).map(str::to_string) else {
        return;
    };
    let mine = |(k, _): &(String, Value)| *k == top;
    let i = st
        .activity
        .iter()
        .position(|x| mine(x) && x.1["ok"] != Value::Bool(true))
        .or_else(|| st.activity.iter().position(mine))
        .unwrap_or(0);
    let Some((k, e)) = st.activity.remove(i) else { return };
    if !st.earlier.contains_key(&k) && st.earlier.len() >= EARLIER_MAX {
        if let Some(old) = st.earlier.iter().min_by_key(|(_, x)| x.to).map(|(k, _)| k.clone()) {
            st.earlier.remove(&old);
        }
    }
    st.earlier.entry(k).or_default().take(&e);
}

fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// the process a claim line came from, for the activity feed: its pid from the socket's peer
/// credentials and the program that started it, when the OS tells
fn claim_from(pid: Option<u32>) -> String {
    match (pid, sock::parent_hint(pid)) {
        (Some(p), Some(h)) => format!("process {p}, started by {h}"),
        (Some(p), None) => format!("process {p}"),
        _ => "a process of this user (unknown)".into(),
    }
}

/// a fresh per-connection token (128 random bits, hex)
fn token() -> Option<String> {
    let mut b = [0u8; 16];
    crate::vaultfs::os_random(&mut b).ok()?;
    Some(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// one line of at most `max` bytes that must arrive whole within `within`; Ok(None) = EOF;
/// an over-long line or a line not done in time is an error (the connection is closed)
fn read_line(r: &mut BufReader<UnixStream>, max: u64, within: Duration) -> std::io::Result<Option<String>> {
    let deadline = Instant::now() + within;
    let mut buf = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "no whole line in time"));
        }
        r.get_ref().set_read_timeout(Some(left))?;
        let avail = match r.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if avail.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        let room = (max + 1).saturating_sub(buf.len() as u64) as usize;
        let (n, end) = match avail.iter().position(|&b| b == b'\n') {
            Some(i) if i < room => (i + 1, true),
            _ => (avail.len().min(room), false),
        };
        buf.extend_from_slice(&avail[..n]);
        r.consume(n);
        if buf.len() as u64 > max {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "line too long"));
        }
        if end {
            break;
        }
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
        Arc::new_cyclic(|me| Runtime {
            conf,
            index,
            shared,
            tools,
            st: Mutex::new(State::default()),
            saved,
            pace: Mutex::new(Pace { left: STATE_BURST, at: Instant::now(), later: false }),
            sock_slots: Slots::new(SOCK_CONNS),
            me: me.clone(),
            lane: Mutex::new(Lane::default()),
            slots: Slots::new(LIMITS.conns),
            preauth: PreAuth::new(LIMITS.preauth, LIMITS.preauth_per_peer),
            budget: Mutex::new(Budget::new(LIMITS.consent_per_min, 1)),
            denied: Mutex::new(super::denied::Gate::new()),
        })
    }

    /// keep the proposal store and the overlays (best effort, like File recovery:
    /// a failure is logged, never returned to the call that changed them). Paced: STATE_BURST
    /// writes at once, then one per STATE_GAP; a save over the pace is written by a short-lived
    /// thread at the next slot with the state as it is then, so the last change always lands.
    pub fn save_state(&self) {
        self.note_pruned();
        if self.conf.state_dir.is_none() {
            return;
        }
        let due = self.pace.lock().unwrap_or_else(|e| e.into_inner()).take(Instant::now());
        let wait = match due {
            Ok(()) => return self.flush_state(),
            Err(None) => return,
            Err(Some(w)) => w,
        };
        let me = self.me.clone();
        let later = std::thread::Builder::new().name("agent-state".into()).spawn(move || {
            std::thread::sleep(wait);
            if let Some(rt) = me.upgrade() {
                rt.pace.lock().unwrap_or_else(|e| e.into_inner()).later = false;
                rt.flush_state();
            }
        });
        if later.is_err() {
            self.pace.lock().unwrap_or_else(|e| e.into_inner()).later = false;
            self.flush_state();
        }
    }

    /// expire/forget old proposals now and put a line into the activity feed when any
    /// were removed (open ones last proposals::OPEN_TTL_MS, done ones RESOLVED_KEEP_MS)
    pub fn note_pruned(&self) {
        let pruned = {
            let mut st = self.tools.state();
            st.proposals.prune(now_ms());
            st.proposals.take_pruned()
        };
        let Some(p) = pruned else { return };
        eprintln!("[agent] {}", p.describe());
        self.record(
            "",
            json!({"at": now_ms(), "ms": 0, "client": "", "tool": "proposals", "ok": true, "pruned": p.total(),
                   "expired": p.expired, "forgotten": p.forgotten, "dropped": p.dropped, "note": p.describe()}),
        );
    }

    /// write the state now if it changed since the last write (stop, app exit, paced saves)
    pub fn flush_state(&self) {
        let Some(dir) = self.conf.state_dir.as_deref() else { return };
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        let body = self.tools.state().to_json().to_string();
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

    /// the vault this runtime serves: its id and folder identity
    pub fn key(&self) -> Key {
        Key { id: self.conf.vault_id.clone(), folder: self.conf.folder.clone() }
    }

    pub fn is_on(&self) -> bool {
        self.st().on
    }

    /// the socket paths being served now
    pub fn sockets(&self) -> Vec<PathBuf> {
        self.st().socks.iter().map(|(p, _)| p.clone()).collect()
    }

    /// the TCP addresses listened on now (empty = the TCP port is closed)
    pub fn tcp_addrs(&self) -> Vec<SocketAddr> {
        self.st().tcp.as_ref().map(|l| l.addrs.clone()).unwrap_or_default()
    }

    /// THE switch: bring the runtime in line with the stored settings. Off closes everything
    /// at once; on binds (Err = could not serve: the reason, nothing left half bound; or the
    /// TCP port could not be opened: the socket stays served, the port closed); a policy
    /// change while on reaches every session now.
    pub fn apply(self: &Arc<Self>, access: &Access) -> Result<(), String> {
        // served only when the master switch is on AND this vault's own entry, bound to this
        // folder, is on: another vault's switch never serves this one
        let key = self.key();
        self.st().access = access.view(&key);
        if !access.served(&key) {
            self.stop();
            return Ok(());
        }
        let view = access.view(&key);
        let policy = view.policy(&self.conf.vault_id);
        let was_on = self.st().on;
        if !was_on {
            self.start(policy)?;
        } else {
            self.set_policy(policy);
        }
        self.apply_tcp(&view.vault(&self.conf.vault_id).tcp)
    }

    /// the TCP port in line with this vault's (served) TCP settings: open only with TCP on
    /// and a token stored; a non-loopback address only with the network option; a changed
    /// address or port re-opens it (ending the TCP sessions), a changed token / name /
    /// origin list is in force for the next request
    fn apply_tcp(self: &Arc<Self>, tcp: &Tcp) -> Result<(), String> {
        let want = tcp.on && !tcp.token.is_empty();
        let lo = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let bind = match (tcp.network, tcp.bind.parse::<IpAddr>()) {
            (true, Ok(ip)) => ip,
            _ => lo,
        };
        let gate_of = |bind: IpAddr, port: u16| Gate { bind, port, hosts: tcp.hosts.clone(), origins: tcp.origins.clone(), token: tcp.token.clone() };
        let (old, ended) = {
            let mut st = self.st();
            if !st.on {
                return Ok(());
            }
            if let Some(l) = st.tcp.as_ref() {
                if want && l.bind == bind && tcp.port.map_or(true, |p| p == l.port) {
                    *l.gate.lock().unwrap_or_else(|e| e.into_inner()) = gate_of(l.bind, l.port);
                    l.live.store(true, Ordering::SeqCst);
                    return Ok(());
                }
            }
            let old = st.tcp.take();
            let ended = if old.is_some() { std::mem::take(&mut st.tsess) } else { BTreeMap::new() };
            (old, ended)
        };
        if let Some(l) = old {
            close_tcp(l);
            self.denied_end(ended.into_values().map(|s| s.label));
            self.emit_sessions(); // sessions ended and / or the badge drops the address
        }
        if !want {
            return Ok(());
        }
        let listeners = listen(bind, tcp.port)?;
        let port = listeners[0].local_addr().map_err(|e| e.to_string())?.port();
        let gate = Arc::new(Mutex::new(gate_of(bind, port)));
        let live = Arc::new(AtomicBool::new(true));
        let mut l = Listening { bind, port, addrs: Vec::new(), gate, live, loops: Vec::new() };
        for tl in listeners {
            let addr = tl.local_addr().map_err(|e| e.to_string())?;
            match self.tcp_accept_loop(tl, addr, &l.gate, &l.live) {
                Ok(a) => {
                    l.addrs.push(addr);
                    l.loops.push(a);
                }
                Err(e) => {
                    close_tcp(l);
                    return Err(e);
                }
            }
        }
        let shown: Vec<String> = l.addrs.iter().map(|a| a.to_string()).collect();
        let mut st = self.st();
        // switched off meanwhile, or another apply opened the port first: ours is not kept
        if !st.on || st.tcp.is_some() {
            drop(st);
            close_tcp(l);
            return Ok(());
        }
        eprintln!("[agent] TCP listening on {}{}", shown.join(", "), if bind.is_loopback() { "" } else { " (reachable from the network)" });
        st.tcp = Some(l);
        drop(st);
        self.emit_sessions(); // the badge shows the address now
        Ok(())
    }

    fn tcp_accept_loop(self: &Arc<Self>, l: TcpListener, addr: SocketAddr, gate: &Arc<Mutex<Gate>>, live: &Arc<AtomicBool>) -> Result<Accept, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (rt, flag, gate, live) = (Arc::clone(self), Arc::clone(&stop), Arc::clone(gate), Arc::clone(live));
        let thread = std::thread::Builder::new()
            .name("agent-tcp-accept".into())
            .spawn(move || {
                for c in l.incoming() {
                    if flag.load(Ordering::SeqCst) {
                        break;
                    }
                    let c = match c {
                        Ok(c) => c,
                        Err(_) => {
                            // out of descriptors and the like: do not spin
                            std::thread::sleep(std::time::Duration::from_millis(50));
                            continue;
                        }
                    };
                    // a place among the connections without the token (per peer address, fewer
                    // than all), then one of the vault's slots; either missing: a short answer, closed
                    let pre = c.peer_addr().ok().and_then(|p| rt.preauth.take(p.ip()));
                    let slot = pre.as_ref().and_then(|_| rt.slots.take());
                    let (Some(pre), Some(slot)) = (pre, slot) else {
                        let _ = c.set_write_timeout(Some(std::time::Duration::from_secs(1)));
                        let mut c = c;
                        let _ = c.write_all(&http::response(503, &[("Connection", "close")], b""));
                        let _ = c.shutdown(std::net::Shutdown::Both);
                        continue;
                    };
                    let (rt, gate, live) = (Arc::clone(&rt), Arc::clone(&gate), Arc::clone(&live));
                    let _ = std::thread::Builder::new().name("agent-tcp-conn".into()).spawn(move || rt.tcp_conn(c, slot, pre, gate, live));
                }
            })
            .map_err(|e| format!("TCP accept thread: {e}"))?;
        let wake = match addr.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), addr.port()),
            IpAddr::V6(ip) if ip.is_unspecified() => SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), addr.port()),
            _ => addr,
        };
        Ok(Accept { wake, stop, thread })
    }

    fn start(self: &Arc<Self>, policy: Policy) -> Result<(), String> {
        sock::ensure_private_dir(&self.conf.sock_dir, self.conf.uid)?;
        let own = self.conf.sock_dir.join(sock::sock_name(Some(&self.conf.vault_id)));
        let l = sock::bind(&own, self.conf.uid)?;
        // claim tokens of this socket left by a process that ended without cleaning up
        let stale = format!("{}.claim-", sock::sock_name(Some(&self.conf.vault_id)).trim_end_matches(".sock"));
        for e in std::fs::read_dir(&self.conf.sock_dir).into_iter().flatten().flatten() {
            if e.file_name().to_str().is_some_and(|n| n.starts_with(&stale)) {
                let _ = std::fs::remove_file(e.path());
            }
        }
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
                let c = match c {
                    Ok(c) => c,
                    Err(_) => {
                        // out of descriptors and the like: do not spin
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                };
                // one worker thread per connection, at most SOCK_CONNS of them
                let Some(slot) = rt.sock_slots.take() else {
                    let _ = c.set_write_timeout(Some(Duration::from_secs(1)));
                    let mut c = c;
                    let busy = error_response(&Value::Null, -32000, BUSY_MSG).to_string() + "\n";
                    let _ = c.write_all(busy.as_bytes());
                    let _ = c.shutdown(std::net::Shutdown::Both);
                    continue;
                };
                let rt = Arc::clone(&rt);
                let _ = std::thread::Builder::new().name("agent-conn".into()).spawn(move || rt.serve(c, slot));
            }
        });
        stop
    }

    /// access off: stop accepting, close every session with DISABLED_MSG, remove the sockets
    pub fn stop(&self) {
        self.flush_state(); // a paced save is not left for later
        let (socks, sessions, tcp, labels) = {
            let mut st = self.st();
            if !st.on {
                return;
            }
            st.on = false;
            st.gen += 1;
            let labels: Vec<String> = std::mem::take(&mut st.tsess).into_values().map(|s| s.label).collect();
            (std::mem::take(&mut st.socks), std::mem::take(&mut st.sessions), st.tcp.take(), labels)
        };
        self.denied_end(labels);
        if let Some(l) = tcp {
            close_tcp(l);
        }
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

    /// the hook a session's Server calls with a call the policy refused (mcp::denied). Weak: a
    /// TCP session's Server lives in the runtime's own state, so a strong handle would keep it.
    fn denied_hook(self: &Arc<Self>) -> DeniedHook {
        let rt = Arc::downgrade(self);
        Arc::new(move |c: &DeniedCall| match rt.upgrade() {
            Some(rt) => rt.on_denied(c),
            None => Decision::Deny,
        })
    }

    /// a refused call: rationed and maybe asked (BLOCKS while the dialog is up; this session's
    /// call waits, nothing else does), then what the answer stores is written through the one
    /// config writer. A write that fails stores nothing and turns Allow always into Allow once
    /// (the user did allow this call; the session's policy is not widened).
    fn on_denied(&self, c: &DeniedCall) -> Decision {
        let access = self.st().access.clone();
        let vault = self.conf.root.to_string_lossy().into_owned();
        let out = super::denied::decide(&self.denied, &access, &self.conf.vault_id, &vault, c, now_ms(), |q| (self.conf.ask_denied)(q));
        let mut decision = out.decision;
        if !out.persist.is_empty() {
            match (self.conf.persist)(out.persist) {
                Ok(()) => eprintln!("[agent] a refused {:?} call: the answer was stored", c.tool),
                Err(e) => {
                    eprintln!("[agent] a refused {:?} call: the answer was not stored: {e}", c.tool);
                    if decision == Decision::AllowAlways {
                        decision = Decision::AllowOnce;
                    }
                }
            }
        }
        eprintln!("[agent] a refused {:?} call: {decision:?}", c.tool);
        self.emit_sessions(); // the refusal counts changed
        decision
    }

    /// sessions gone: their refusal counts and rationing state go with them
    fn denied_end(&self, labels: impl IntoIterator<Item = String>) {
        let mut g = self.denied.lock().unwrap_or_else(|e| e.into_inner());
        for l in labels {
            g.end_session(&l);
        }
    }

    /// one session's refusal counts for the Settings page
    fn denied_counts(&self, label: &str) -> super::denied::Counts {
        self.denied.lock().unwrap_or_else(|e| e.into_inner()).counts(label)
    }

    /// end one session (the Settings page's revoke); false = no such session
    pub fn revoke(&self, id: u64) -> bool {
        let s = {
            let mut st = self.st();
            if let Some(sid) = st.tsess.iter().find(|(_, s)| s.id == id).map(|(k, _)| k.clone()) {
                if let Some(s) = st.tsess.remove(&sid) {
                    eprintln!("[agent] revoked session {id} ({}, TCP)", s.client);
                    drop(st);
                    self.denied_end([s.label]);
                    self.emit_sessions();
                    return true;
                }
                drop(st);
                self.emit_sessions();
                return true;
            }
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

    /// the connected clients for the Settings page / the title suffix; "refused" = the session's
    /// refused calls, "suppressed" = the ones refused without a question (mcp::denied)
    pub fn clients(&self) -> Vec<Value> {
        let st = self.st();
        let mut v: Vec<Value> = st
            .sessions
            .iter()
            .map(|(t, s)| {
                let n = self.denied_counts(t);
                json!({"id": s.id, "client": s.client, "hint": s.hint, "since": s.since_ms, "last": s.last, "via": "socket", "refused": n.refused, "suppressed": n.suppressed})
            })
            .collect();
        v.extend(st.tsess.values().map(|s| {
            let n = self.denied_counts(&s.label);
            json!({"id": s.id, "client": s.client, "hint": format!("TCP {}", s.remote), "since": s.since_ms, "last": s.last, "via": "tcp", "refused": n.refused, "suppressed": n.suppressed})
        }));
        v
    }

    /// the activity log, oldest first
    /// (the "earlier calls" lines first: what no longer fits, per session)
    pub fn activity(&self) -> Vec<Value> {
        let st = self.st();
        let mut v: Vec<Value> = st.earlier.values().map(Earlier::line).collect();
        v.sort_by_key(|e| e["at"].as_u64().unwrap_or(0));
        v.extend(st.activity.iter().map(|(_, e)| e.clone()));
        v
    }

    fn emit_sessions(&self) {
        // "tcp": the addresses listened on (the badge shows them; never the token)
        let tcp: Vec<String> = self.tcp_addrs().iter().map(|a| a.to_string()).collect();
        let v = json!({"on": self.is_on(), "clients": self.clients(), "tcp": tcp});
        (self.conf.events)(EV_SESSIONS, &v);
    }

    fn record(&self, token: &str, entry: Value) {
        {
            let mut st = self.st();
            let last = entry["tool"].as_str().map(str::to_string);
            if let Some(s) = st.sessions.get_mut(token) {
                s.last = last;
            } else if let Some(s) = st.tsess.get_mut(token) {
                s.last = last;
            }
            st.activity.push_back((token.to_string(), entry.clone()));
            while st.activity.len() > ACTIVITY_MAX {
                feed_trim(&mut st);
            }
        }
        (self.conf.events)(EV_ACTIVITY, &entry);
    }

    /// a claim (socket line or spool): Some(status) when Agent access is on for this vault,
    /// the file is inside it and the vault's claim rate (CLAIMS_PER_MIN) is not used up.
    /// Any program of this user can send one, so the claimer's name is shown as
    /// "<name>, claimed (unverified)" and every claim taken goes into the activity feed with
    /// `from` (the process that sent it, or the spool).
    pub fn claim(&self, req: &ClaimReq, from: &str) -> Option<&'static str> {
        if !self.is_on() {
            return None;
        }
        let p = vault_rel(&self.conf.root, Path::new(&req.path))?;
        let hash = req.hash.trim().to_ascii_lowercase();
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let name = format!("{}, {CLAIMED}", shown_name(&req.client, super::bridge::CLIENT_MAX));
        let t0 = now_ms();
        let n = {
            let mut st = self.st();
            if t0.saturating_sub(st.claims_win.0) >= 60_000 {
                st.claims_win = (t0, 0);
            }
            st.claims_win.1 += 1;
            st.claims_win.1
        };
        if n > CLAIMS_PER_MIN {
            eprintln!("[agent] claim for {} refused: more than {CLAIMS_PER_MIN} claims this minute", p.as_string());
            if n == CLAIMS_PER_MIN + 1 {
                let err = format!("more than {CLAIMS_PER_MIN} claims this minute; refused until the minute is over");
                self.record("", json!({"at": t0, "ms": 0, "client": name, "tool": "claim", "ok": false, "error": err, "path": p.as_string(), "from": from}));
            }
            return None;
        }
        use opensidian_mcp_core::host::Host;
        let host = AppHost::new(self.conf.root.clone(), Arc::clone(&self.index), Arc::clone(&self.shared));
        let current = host.read_text(&p).ok();
        let claim = opensidian_mcp_core::provenance::Claim {
            id: String::new(),
            path: p.as_string(),
            content_hash: hash.clone(),
            ranges: None,
            client: name.clone(),
            session: "cli".into(),
            note: req.note.as_deref().map(|n| clean(n, super::bridge::NOTE_MAX)),
            at_ms: req.at_ms,
        };
        // a note agent access has not tracked yet: the claim's change is replayed from the
        // version before it, so the claim matches by hash now. That version is the index's
        // copy while the watcher has not reconciled the change yet (the hook usually runs
        // within the tick), else File recovery's newest other version (the change was seen
        // while access was off, or the claim was spooled while the app was closed); none =
        // the claim waits and expires as designed. Each is read under its own lock alone,
        // before the vault state lock (lock order: index, then history, then state).
        let tracked = self.tools.state().provenance(&p).is_some();
        let previous = match (&current, tracked) {
            (Some(cur), false) if opensidian_mcp_core::hunks::content_hash(cur) == hash => {
                let ix = super::host::note_key(&p).and_then(|k| {
                    let g = self.index.lock().unwrap_or_else(|e| e.into_inner());
                    g.content(&k).filter(|t| t != cur).map(str::to_string)
                });
                ix.or_else(|| self.previous_version(&p, &hash))
            }
            _ => None,
        };
        let (id, status) =
            self.tools.state().submit_claim_recovering(&p, current.as_deref(), previous.as_deref(), claim, now_ms());
        eprintln!("[agent] claim {id} {} from {from}: {}", p.as_string(), status.as_str());
        self.record(
            "",
            json!({"at": t0, "ms": now_ms().saturating_sub(t0), "client": name, "tool": "claim", "ok": true,
                   "status": status.as_str(), "path": p.as_string(), "from": from}),
        );
        self.save_state();
        Some(status.as_str())
    }

    fn previous_version(&self, p: &opensidian_mcp_core::paths::VaultPath, now: &str) -> Option<String> {
        previous_version(&crate::FILEHIST, &self.conf.root, p, now)
    }

    /// the watcher's external changes of notes (watch_tick, Change::texts / renamed /
    /// removed) while access is on: an outside edit gets the app's previous text as its
    /// baseline, so only the changed characters become external / agent_claimed and a
    /// hook's claim matches in either order (mcp-design §11.6, §11.9). Called after the
    /// watcher released the index lock: a tool call holds the vault state while it writes
    /// through the index, so the state lock is never taken under the index lock. Best
    /// effort: a path that is not a vault note is skipped, nothing here can fail the tick.
    pub fn observe(&self, c: &crate::watcher::Change) {
        if !self.is_on() || (c.texts.is_empty() && c.renamed.is_empty() && c.removed.is_empty()) {
            return;
        }
        use opensidian_mcp_core::paths::VaultPath;
        let note = |n: &str| VaultPath::parse(&format!("{n}.md")).ok();
        let now = now_ms();
        let dropped = {
            let mut st = self.tools.state();
            for (n, before, after) in &c.texts {
                if let Some(p) = note(n) {
                    st.observe_external(&p, before.as_deref(), after, now);
                }
            }
            for (from, to) in &c.renamed {
                if let (Some(a), Some(b)) = (note(from), note(to)) {
                    st.renamed(&a, &b);
                }
            }
            for n in &c.removed {
                if let Some(p) = note(n) {
                    st.forget(&p);
                }
            }
            st.claims.expire(now)
        };
        for cl in dropped {
            eprintln!("[agent] claim {} {}: expired unmatched", cl.id, cl.path);
        }
        self.save_state();
    }

    /// on start: every spooled claim for this vault is submitted and its file removed
    /// (claims for other vaults stay for their own process). Only while access is on: else the
    /// spool is left as it is for a later start
    pub fn ingest_spool(&self, spool_dir: &Path) -> usize {
        let mut n = 0;
        if !self.is_on() {
            return n;
        }
        for (f, req) in super::bridge::read_spool(spool_dir) {
            if self.claim(&req, "the claim spool (sent while the app was closed)").is_some() {
                let _ = std::fs::remove_file(&f);
                n += 1;
            }
        }
        n
    }

    /// one connection, on its own thread, holding one of the vault's socket slots until it ends
    fn serve(self: Arc<Self>, c: UnixStream, _slot: Slot) {
        let pid = match sock::peer_check(&c, self.conf.uid) {
            Ok(pid) => pid,
            Err(e) => return eprintln!("[agent] {e}"),
        };
        let _ = c.set_write_timeout(Some(std::time::Duration::from_secs(30)));
        let (Ok(rd), Ok(wr)) = (c.try_clone(), c.try_clone()) else { return };
        let out = Arc::new(Mutex::new(wr));
        let mut r = BufReader::new(rd);
        let first = match read_line(&mut r, FIRST_LINE_MAX, FIRST_LINE_TIME) {
            Ok(Some(l)) => l,
            _ => return,
        };
        let v: Value = serde_json::from_str(first.trim()).unwrap_or(Value::Null);
        if let Some(cl) = v.get(CLAIM_KEY) {
            let ans = self.claim_line(cl, v.get("token").and_then(Value::as_str), pid);
            let _ = send(&out, &[ans.to_string()]);
            return;
        }
        self.session(c, r, out, pid, first);
    }

    /// a claim line on the socket from the process `peer`: taken only for a note of this
    /// vault, with the claim token of a live session, from a process that session's agent
    /// program started. The claim is labelled as the claimer names itself, "claimed
    /// (unverified)", and shows in the activity feed with the sending process and the session
    /// it came through. A refused claim line shows there too (at most CLAIMS_PER_MIN a minute).
    fn claim_line(&self, cl: &Value, token: Option<&str>, peer: Option<u32>) -> Value {
        let no = json!({"ok": false, "status": null});
        let Ok(req) = serde_json::from_value::<ClaimReq>(cl.clone()) else { return no };
        let Some(p) = vault_rel(&self.conf.root, Path::new(&req.path)) else { return no };
        let lineage = peer.map(sock::lineage).unwrap_or_default();
        let from = token.and_then(|t| {
            let st = self.st();
            let found = st.sessions.iter().find(|(_, s)| s.claim.as_ref().is_some_and(|c| c.admits(t, &lineage))).map(|(_, s)| s.client.clone());
            found
        });
        let Some(client) = from else {
            eprintln!("[agent] claim {}: refused, not from a connected agent", p.as_string());
            let t0 = now_ms();
            let n = {
                let mut st = self.st();
                if t0.saturating_sub(st.claims_refused_win.0) >= 60_000 {
                    st.claims_refused_win = (t0, 0);
                }
                st.claims_refused_win.1 += 1;
                st.claims_refused_win.1
            };
            if n <= CLAIMS_PER_MIN {
                let name = format!("{}, {CLAIMED}", shown_name(&req.client, super::bridge::CLIENT_MAX));
                self.record(
                    "",
                    json!({"at": t0, "ms": 0, "client": name, "tool": "claim", "ok": false, "error": CLAIM_REFUSED_MSG,
                           "path": p.as_string(), "from": claim_from(peer)}),
                );
            }
            return json!({"ok": false, "status": null, "refused": CLAIM_REFUSED_MSG});
        };
        let status = self.claim(&req, &format!("{}, through the connection of {client}", claim_from(peer)));
        json!({"ok": status.is_some(), "status": status})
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
                client = shown_name(msg["params"]["clientInfo"]["name"].as_str().unwrap_or("unknown"), NAME_MAX);
                match self.admit(&client, hint.as_deref(), pid, &conn, &out, &ready) {
                    Admit::Allowed(t) => {
                        server.session = t.clone();
                        host.set_agent(&client);
                        server.denied = Some(self.denied_hook());
                        token = Some(t);
                    }
                    Admit::Denied => {
                        let _ = send(&out, &[error_response(&msg["id"], DENIED, DENIED_MSG).to_string()]);
                        break;
                    }
                    Admit::Busy => {
                        let _ = send(&out, &[error_response(&msg["id"], CONNECT_BUSY, CONNECT_BUSY_MSG).to_string()]);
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
            let tool = (method == "tools/call").then(|| shown_name(msg["params"]["name"].as_str().unwrap_or("?"), NAME_MAX));
            let t0 = now_ms();
            let lines = server.handle_line(&mut host, &l);
            if token.is_some() && server.phase != opensidian_mcp_core::protocol::Phase::New {
                ready.store(true, Ordering::SeqCst);
            }
            if let (Some(tool), Some(t)) = (&tool, &token) {
                let res = lines.iter().filter_map(|x| serde_json::from_str::<Value>(x).ok()).find(|x| x.get("id") == msg.get("id"));
                let err = res.as_ref().and_then(call_error);
                self.record(
                    t,
                    json!({"at": t0, "ms": now_ms().saturating_sub(t0), "client": client, "tool": tool, "target": call_target(&msg), "ok": err.is_none(), "error": err}),
                );
            }
            if tool.is_some() {
                self.save_state();
            }
            if !send(&out, &lines) {
                break;
            }
            // before the connection is allowed only short lines, and soon
            let (max, within) = if token.is_some() { (LINE_MAX, SESSION_IDLE) } else { (FIRST_LINE_MAX, FIRST_LINE_TIME) };
            line = match read_line(&mut r, max, within) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("[agent] connection closed: {e}");
                    None
                }
            };
        }
        server.close();
        if let Some(t) = token.clone() {
            self.denied_end([t]);
        }
        if let Some(t) = token {
            let gone = self.st().sessions.remove(&t);
            if let Some(s) = gone {
                eprintln!("[agent] session {} ({}) ended", s.id, s.client);
                self.emit_sessions();
            }
        }
        let _ = conn.shutdown(std::net::Shutdown::Both);
    }

    /// a place in the vault's Lane, then the native AgentConnect question; Allow -> a token,
    /// the session registered. No place = Busy: nothing asked, and not a No
    fn admit(&self, client: &str, hint: Option<&str>, pid: Option<u32>, conn: &UnixStream, out: &Arc<Mutex<UnixStream>>, ready: &Arc<AtomicBool>) -> Admit {
        let who = format!("{client}\u{0}{}", hint.unwrap_or(""));
        if !self.lane.lock().unwrap_or_else(|e| e.into_inner()).take(&who, Instant::now()) {
            eprintln!("[agent] connection question of {client:?} not asked: busy");
            return Admit::Busy;
        }
        let place = LanePlace { lane: &self.lane, client: who.clone() };
        let mode = { self.st().policy.mode };
        let q = consent::agent_connect_question(client, hint, &self.conf.root.to_string_lossy(), mode.as_str());
        let allowed = (self.conf.ask)(consent::Kind::AgentConnect, q);
        drop(place);
        if allowed {
            self.lane.lock().unwrap_or_else(|e| e.into_inner()).allowed(&who);
        }
        if !allowed {
            eprintln!("[agent] connection of {client:?} (self-reported) denied");
            return Admit::Denied;
        }
        let (Some(t), Ok(conn)) = (token(), conn.try_clone()) else { return Admit::Denied };
        let claim = self.claim_token(pid);
        {
            let mut st = self.st();
            // switched off while the question was up: nothing to admit to
            if !st.on {
                return Admit::Denied;
            }
            st.next_id += 1;
            let id = st.next_id;
            st.sessions.insert(
                t.clone(),
                Sess { id, client: client.to_string(), hint: hint.map(str::to_string), since_ms: now_ms(), last: None, conn, out: Arc::clone(out), ready: Arc::clone(ready), claim },
            );
        }
        eprintln!("[agent] connection of {client:?} (self-reported) allowed");
        self.emit_sessions();
        Admit::Allowed(t)
    }

    /// a claim token for a session whose bridge is the process `bridge`, written for its
    /// agent program (the bridge's parent). None where that program is unknown on a system
    /// that should know it, or the file cannot be written: the session works, its claims
    /// are refused.
    fn claim_token(&self, bridge: Option<u32>) -> Option<ClaimTok> {
        let agent = match bridge {
            Some(b) => Some(sock::ppid(b).filter(|a| *a > 1)?),
            None if cfg!(target_os = "linux") => return None,
            None => None,
        };
        let token = token()?;
        let file = self.conf.sock_dir.join(sock::claim_token_name(&sock::sock_name(Some(&self.conf.vault_id)), agent));
        match sock::write_private(&file, &token) {
            Ok(()) => Some(ClaimTok { token, agent, file }),
            Err(e) => {
                eprintln!("[agent] claim token not written: {e}");
                None
            }
        }
    }

    /// one TCP connection, on its own thread, holding one of the vault's slots: requests
    /// one after another (HTTP/1.1 keep-alive) while the listener is live. The head has
    /// LIMITS.preauth_time until a head with the token passed the Gate (then the place among
    /// the connections without the token is given back; a kept-alive connection has
    /// LIMITS.idle_time for its next head), the body LIMITS.body_time; the Gate runs on the
    /// head before a body byte is read.
    fn tcp_conn(self: Arc<Self>, s: TcpStream, _slot: Slot, pre: PreAuthSlot, gate: Arc<Mutex<Gate>>, live: Arc<AtomicBool>) {
        let Ok(peer) = s.peer_addr() else { return };
        let _ = s.set_nodelay(true);
        let _ = s.set_write_timeout(Some(std::time::Duration::from_secs(30)));
        let Ok(mut w) = s.try_clone() else { return };
        let mut r = BufReader::new(Timed::new(s, LIMITS.head_time));
        let mut pre = Some(pre);
        loop {
            if !live.load(Ordering::SeqCst) {
                break;
            }
            r.get_mut().reset(if pre.is_some() { LIMITS.preauth_time } else { LIMITS.idle_time });
            let mut req = match http::read_head(&mut r, &LIMITS) {
                Ok(Some(q)) => q,
                Ok(None) => break,
                Err(code) => return fail(&mut w, &mut r, code),
            };
            if !live.load(Ordering::SeqCst) {
                break;
            }
            let g = gate.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Err(code) = g.check(&req) {
                return fail(&mut w, &mut r, code);
            }
            pre = None; // the token was shown: no longer counted among the connections without it
            if req.route() != "/mcp" {
                return fail(&mut w, &mut r, 404);
            }
            if !matches!(req.method.as_str(), "POST" | "DELETE") {
                // no server-to-client stream is offered (GET), nothing else is defined
                let _ = w.write_all(&http::response(405, &[("Allow", "POST, DELETE"), ("Connection", "close")], b""));
                return drain_close(&mut w, &mut r);
            }
            // the full body size only inside a session this peer holds
            let known = req.header("mcp-session-id").is_some_and(|sid| self.st().tsess.get(sid).is_some_and(|t| t.remote.ip() == peer.ip()));
            r.get_mut().reset(LIMITS.body_time);
            if let Err(code) = http::read_body(&mut r, &mut req, if known { LIMITS.body } else { LIMITS.body_init }) {
                return fail(&mut w, &mut r, code);
            }
            let (code, sid, body) = self.tcp_request(&req, peer);
            let close = code >= 400 || req.header("connection").is_some_and(|v| v.eq_ignore_ascii_case("close"));
            let mut hs: Vec<(&str, &str)> = Vec::new();
            if !body.is_empty() {
                hs.push(("Content-Type", "application/json"));
            }
            if let Some(sid) = sid.as_deref() {
                hs.push(("Mcp-Session-Id", sid));
            }
            if close {
                hs.push(("Connection", "close"));
            }
            if w.write_all(&http::response(code, &hs, &body)).is_err() {
                break;
            }
            if close {
                return drain_close(&mut w, &mut r);
            }
        }
        let _ = w.shutdown(std::net::Shutdown::Both);
    }

    /// one request that passed the Gate: (status, the session id to send back, JSON body)
    fn tcp_request(self: &Arc<Self>, req: &Request, peer: SocketAddr) -> (u16, Option<String>, Vec<u8>) {
        let sid = req.header("mcp-session-id");
        if req.method == "DELETE" {
            let Some(sid) = sid else { return (400, None, Vec::new()) };
            let gone = {
                let mut st = self.st();
                let held = st.tsess.get(sid).is_some_and(|t| t.remote.ip() == peer.ip());
                if held {
                    st.tsess.remove(sid)
                } else {
                    None
                }
            };
            return match gone {
                Some(t) => {
                    eprintln!("[agent] session {} ({}, TCP) ended", t.id, t.client);
                    self.denied_end([t.label]);
                    self.emit_sessions();
                    (200, None, Vec::new()) // not 204: every answer carries a Content-Length
                }
                None => (404, None, Vec::new()),
            };
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&req.body) else { return (400, None, Vec::new()) };
        if !msg.is_object() {
            return (400, None, Vec::new()); // one message per POST (no batches)
        }
        let method = msg["method"].as_str().unwrap_or("");
        let Some(sid) = sid else {
            // no session yet: only an initialize request starts one
            if method == "initialize" && msg.get("id").is_some() {
                return self.tcp_init(&msg, peer);
            }
            return (400, None, Vec::new());
        };
        if method == "initialize" {
            return (400, None, Vec::new()); // the server makes the session, never the client
        }
        let (work, proto) = {
            let st = self.st();
            match st.tsess.get(sid) {
                Some(t) if t.remote.ip() == peer.ip() && st.on => (Arc::clone(&t.work), t.proto.clone()),
                _ => return (404, None, Vec::new()),
            }
        };
        if let Some(v) = req.header("mcp-protocol-version") {
            if proto.as_deref() != Some(v) {
                return (400, None, Vec::new());
            }
        }
        let line = msg.to_string();
        let tool = (method == "tools/call").then(|| shown_name(msg["params"]["name"].as_str().unwrap_or("?"), NAME_MAX));
        let t0 = now_ms();
        let lines = {
            let mut wk = work.lock().unwrap_or_else(|e| e.into_inner());
            {
                let st = self.st();
                if !st.on || !st.tsess.contains_key(sid) {
                    return (404, None, Vec::new()); // revoked or switched off meanwhile
                }
                if st.gen != wk.gen {
                    wk.gen = st.gen;
                    let _ = wk.server.set_policy(st.policy.clone());
                }
            }
            let Work { server, host, .. } = &mut *wk;
            server.handle_line(host, &line)
        };
        let id = msg.get("id");
        let res = id.and_then(|id| lines.iter().filter_map(|x| serde_json::from_str::<Value>(x).ok()).find(|x| x.get("id") == Some(id)));
        if let Some(tool) = &tool {
            let err = res.as_ref().and_then(call_error);
            let client = self.st().tsess.get(sid).map(|t| t.client.clone()).unwrap_or_default();
            self.record(sid, json!({"at": t0, "ms": now_ms().saturating_sub(t0), "client": client, "tool": tool, "target": call_target(&msg), "ok": err.is_none(), "error": err}));
            self.save_state();
        }
        match (msg.get("method").is_some() && id.is_some(), res) {
            (true, Some(r)) => (200, None, r.to_string().into_bytes()),
            (true, None) => (500, None, Vec::new()),
            // a notification or a response from the client
            (false, _) => (202, None, Vec::new()),
        }
    }

    /// an initialize without a session: the consent budget, the native question naming the
    /// client and the remote address, then a session id made here
    fn tcp_init(self: &Arc<Self>, msg: &Value, peer: SocketAddr) -> (u16, Option<String>, Vec<u8>) {
        let client = shown_name(msg["params"]["clientInfo"]["name"].as_str().unwrap_or("unknown"), NAME_MAX);
        if !self.budget.lock().unwrap_or_else(|e| e.into_inner()).take(std::time::Instant::now()) {
            eprintln!("[agent] TCP connection question of {client:?} not asked: too many");
            return (429, None, Vec::new());
        }
        let (mode, policy, gen) = {
            let st = self.st();
            (st.policy.mode, st.policy.clone(), st.gen)
        };
        let q = consent::agent_connect_tcp_question(&client, &peer.to_string(), &self.conf.root.to_string_lossy(), mode.as_str());
        let allowed = (self.conf.ask)(consent::Kind::AgentConnect, q);
        self.budget.lock().unwrap_or_else(|e| e.into_inner()).release();
        if !allowed {
            eprintln!("[agent] TCP connection of {client:?} (self-reported) from {} denied", peer.ip());
            return (200, None, error_response(&msg["id"], DENIED, DENIED_MSG).to_string().into_bytes());
        }
        // the session id is the client's handle (sent back on every request); the protocol
        // session label is another random value, so the handle never lands in any state
        let (Some(sid), Some(label)) = (http::session_id(), token()) else { return (503, None, Vec::new()) };
        let mut server = Server::for_vault(&label, policy, self.tools.clone());
        server.denied = Some(self.denied_hook());
        let mut host = AppHost::new(self.conf.root.clone(), Arc::clone(&self.index), Arc::clone(&self.shared));
        host.set_agent(&client);
        let lines = server.handle_line(&mut host, &msg.to_string());
        let res = lines.iter().filter_map(|x| serde_json::from_str::<Value>(x).ok()).find(|x| x.get("id") == msg.get("id"));
        let Some(res) = res else { return (500, None, Vec::new()) };
        if server.phase == opensidian_mcp_core::protocol::Phase::New {
            return (200, None, res.to_string().into_bytes()); // initialize refused (e.g. its arguments): no session
        }
        let proto = server.protocol_version.clone();
        {
            let mut st = self.st();
            if !st.on || st.tcp.is_none() {
                return (404, None, Vec::new()); // switched off while the question was up
            }
            st.next_id += 1;
            let id = st.next_id;
            st.tsess.insert(
                sid.clone(),
                TSess { id, client: client.clone(), remote: peer, since_ms: now_ms(), last: None, proto, work: Arc::new(Mutex::new(Work { server, host, gen })), label },
            );
        }
        eprintln!("[agent] TCP connection of {client:?} (self-reported) from {} allowed", peer.ip());
        self.emit_sessions();
        (200, Some(sid), res.to_string().into_bytes())
    }
}

/// the TCP listeners for `bind` (the network address, or the loopback: 127.0.0.1 and,
/// best effort, ::1 on the same port). `port` None = the first free port of PORT_AUTO.
fn listen(bind: IpAddr, port: Option<u16>) -> Result<Vec<TcpListener>, String> {
    let ports: Vec<u16> = match port {
        Some(p) => vec![p],
        None => super::cfg::PORT_AUTO.collect(),
    };
    for p in &ports {
        match TcpListener::bind(SocketAddr::new(bind, *p)) {
            Ok(l) => {
                let mut v = vec![l];
                if bind == IpAddr::V4(Ipv4Addr::LOCALHOST) {
                    if let Ok(l6) = TcpListener::bind(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), *p)) {
                        v.push(l6);
                    }
                }
                return Ok(v);
            }
            Err(e) if port.is_some() => return Err(format!("TCP {}: {e}", SocketAddr::new(bind, *p))),
            Err(_) => continue,
        }
    }
    Err(format!("TCP: no free port in {}-{}", super::cfg::PORT_AUTO.start(), super::cfg::PORT_AUTO.end()))
}

/// close the TCP port now: no further request on a kept-alive connection, every accept loop
/// woken and joined (so nothing accepts on the port once this returns)
fn close_tcp(l: Listening) {
    l.live.store(false, Ordering::SeqCst);
    for a in l.loops {
        a.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&a.wake, std::time::Duration::from_secs(1));
        let _ = a.thread.join();
    }
    eprintln!("[agent] TCP closed");
}

/// answer `code` and close: the write side first, then what the client still sends is read
/// and dropped (bounded), so the close does not reset the connection before it sees the answer
fn fail(w: &mut TcpStream, r: &mut BufReader<Timed>, code: u16) {
    let _ = w.write_all(&http::response(code, &[("Connection", "close")], b""));
    drain_close(w, r)
}

fn drain_close(w: &mut TcpStream, r: &mut BufReader<Timed>) {
    let _ = w.shutdown(std::net::Shutdown::Write);
    r.get_mut().reset(std::time::Duration::from_secs(1));
    let _ = std::io::copy(&mut r.by_ref().take(LIMITS.body as u64), &mut std::io::sink());
    let _ = w.shutdown(std::net::Shutdown::Both);
}

/// the newest File recovery version of `p` that is not the text with hash `now` (None:
/// no history, the plugin off, or nothing different kept). Only a store the watcher
/// already opened for this vault is read (FileHist::with_open). Bounded: the newest few
/// versions are looked at, one over the agent read cap is not read.
fn previous_version(fh: &crate::filehist::FileHist, root: &Path, p: &opensidian_mcp_core::paths::VaultPath, now: &str) -> Option<String> {
    fh.with_open(root, |h| {
        let e = h.store.versions(&p.as_string()).into_iter().take(8).find(|e| e.sha.as_deref() != Some(now))?;
        if e.size > super::host::READ_CAP {
            return None;
        }
        String::from_utf8(h.store.read_blob(e.sha.as_deref()?).ok()?).ok()
    })
    .flatten()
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
        /// the denied-call questions asked, the answer they get, what was stored
        denied: Arc<Mutex<Vec<String>>>,
        reply: Arc<Mutex<crate::mcp::denied::Reply>>,
        stored: Arc<Mutex<Vec<crate::mcp::cfg::Change>>>,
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
        let denied = Arc::new(Mutex::new(Vec::new()));
        let reply = Arc::new(Mutex::new(crate::mcp::denied::Reply::NotShown));
        let stored = Arc::new(Mutex::new(Vec::new()));
        let (dq, dr, ds) = (Arc::clone(&denied), Arc::clone(&reply), Arc::clone(&stored));
        let conf = Conf {
            root: root.clone(),
            vault_id: crate::filehist::vault_id(&root),
            folder: crate::plugins::dir_identity(&root),
            sock_dir: dir.clone(),
            uid: sock::uid(),
            ask: Arc::new(move |k, q: consent::Question| {
                a.lock().unwrap().push(format!("{k:?}: {}", q.body()));
                allow
            }),
            events: Arc::new(move |n: &str, v: &Value| e.lock().unwrap().push((n.to_string(), v.clone()))),
            ask_denied: Arc::new(move |q: consent::Question| {
                dq.lock().unwrap().push(q.body().to_string());
                *dr.lock().unwrap()
            }),
            persist: Arc::new(move |c: Vec<crate::mcp::cfg::Change>| {
                ds.lock().unwrap().extend(c);
                Ok(())
            }),
            state_dir: Some(state_dir(&base.join("data"), &crate::filehist::vault_id(&root))),
        };
        let rt = Runtime::new(conf, Arc::new(Mutex::new(Index::build(&root))), Arc::new(Shared::default()));
        T { rt, root, dir, asked, events, denied, reply, stored }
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
    fn mcp_client_and_tool_names_are_kept_and_shown_as_plain_text() {
        let t = setup("names", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        let mut c = C::open(&t);
        let raw = "Claude\u{200b}\u{202e} Code\u{2066}\n  X\u{feff}";
        c.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":raw,"version":"1"}}}));
        assert!(c.recv().unwrap()["result"].is_object());
        c.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        // a refused call (Suggest mode) and an unknown tool with a hidden direction mark
        c.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"note_edit","arguments":{"path":"A.md","base_hash":"x","edits":[]}}}));
        assert_eq!(c.recv().unwrap()["result"]["isError"], true);
        c.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"note_read\u{202e}","arguments":{}}}));
        assert!(c.recv().is_some());
        let shown = "Claude Code X";
        let asked = t.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(asked[0].contains(&format!("{shown:?}")), "the connection question: {asked:?}");
        for q in t.denied.lock().unwrap().iter() {
            assert!(q.contains(&format!("{shown:?} (self-reported)")), "the refused-call question: {q}");
        }
        let cl = t.rt.clients();
        assert_eq!(cl.len(), 1);
        assert_eq!(cl[0]["client"], shown, "{cl:?}");
        let act = t.rt.activity();
        assert!(act.len() >= 2, "{act:?}");
        for e in &act {
            assert_eq!(e["client"], shown, "{e}");
        }
        assert_eq!(act.last().unwrap()["tool"], "note_read", "{act:?}");
        assert!(t.rt.activity().iter().all(|e| !e.to_string().contains('\u{202e}')));
    }

    /// the agent badge and the activity feed are drawn in a closed shadow root on a host outside
    /// the body element whose reachable properties are pinned inline with !important; the page's stylesheet
    /// (and so a vault's CSS snippet aimed at the same ids) has no hold on them, and whether the
    /// badge shows is read from Rust (agent_get), never from an event's payload
    #[test]
    fn agent_badge_and_feed_are_out_of_reach_of_vault_css() {
        let js = include_str!("../../../ui/agent.js");
        let css = include_str!("../../../ui/style.css");
        assert!(js.contains(r#"attachShadow({ mode: "closed" })"#), "a closed shadow root");
        assert!(js.contains("document.documentElement.appendChild(host)"), "its host sits outside <body>");
        assert!(js.contains(r#"host.style.setProperty(k, v, "important")"#), "the host's properties are pinned");
        for p in ["display", "visibility", "opacity", "transform", "clip-path", "filter"] {
            assert!(js.contains(&format!(r#"["{p}", "#)), "{p} is pinned");
        }
        assert!(js.contains("presence().appendChild(badge)") && js.contains("presence().appendChild(panel)"));
        assert!(!js.contains("document.body.appendChild(badge)") && !js.contains("document.body.appendChild(panel)"));
        assert!(!css.contains("#agentbadge") && !css.contains("#agentfeed"), "no page rule styles them");
        assert!(!js.contains("on = !!(e.payload && e.payload.on)"), "shown or not comes from agent_get");
        assert!(js.contains("on = !!(r && r.running)"));
    }

    #[test]
    fn feed_trim_takes_from_the_busiest_session_and_refused_calls_first() {
        let mut st = State::default();
        st.activity.push_back(("b".into(), json!({"at":1,"client":"B","tool":"note_read","target":"S.md","ok":true})));
        st.activity.push_back(("a".into(), json!({"at":2,"client":"A","tool":"note_read","target":"A.md","ok":true})));
        st.activity.push_back(("a".into(), json!({"at":3,"client":"A","tool":"x","ok":false})));
        st.activity.push_back(("a".into(), json!({"at":4,"client":"A","tool":"x","ok":false})));
        let ats = |st: &State| st.activity.iter().map(|(_, e)| e["at"].as_u64().unwrap()).collect::<Vec<_>>();
        feed_trim(&mut st);
        assert_eq!(ats(&st), vec![1, 2, 4]);
        feed_trim(&mut st);
        assert_eq!(ats(&st), vec![1, 2]);
        feed_trim(&mut st);
        assert_eq!(ats(&st), vec![1], "b's read stays");
        let e = st.earlier["a"].line();
        assert_eq!((e["calls"].as_u64(), e["refused"].as_u64()), (Some(3), Some(2)), "{e}");
        assert_eq!(e["targets"], json!(["A.md"]));
        assert_eq!((e["client"].as_str(), e["at"].as_u64(), e["to"].as_u64()), (Some("A"), Some(2), Some(4)));
    }

    /// the feed names what a call read, and a flood of calls from one agent neither pushes out
    /// another agent's lines nor the note it read itself (kept, or summed up in an "earlier calls" line)
    #[test]
    fn mcp_feed_names_reads_and_keeps_every_agents_share() {
        let t = setup("feedfair", true);
        t.rt.apply(&access(&t, true, "read")).unwrap();
        let (mut a, mut b) = (C::open(&t), C::open(&t));
        a.init();
        b.init();
        let read = |c: &mut C, id: u64| {
            c.send(json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"note_read","arguments":{"path":"A.md"}}}));
            assert_ne!(c.recv().unwrap()["result"]["isError"], true);
        };
        read(&mut b, 2);
        read(&mut a, 2);
        let named = |t: &T| t.rt.activity().into_iter().filter(|e| e.to_string().contains("A.md")).collect::<Vec<_>>();
        let n = named(&t);
        assert_eq!(n.len(), 2, "both reads name the note: {:?}", t.rt.activity());
        assert!(n.iter().all(|e| e["tool"] == "note_read" && e["target"] == "A.md"), "{n:?}");
        // agent a: more calls than the feed keeps (past its read rate, so most of them are refused)
        for i in 0..(ACTIVITY_MAX as u64 + 50) {
            let (name, args) = ("vault_search", json!({"query": format!("apples {i}")}));
            a.send(json!({"jsonrpc":"2.0","id":10 + i,"method":"tools/call","params":{"name":name,"arguments":args}}));
            assert!(a.recv().is_some());
        }
        let act = t.rt.activity();
        assert!(act.len() <= ACTIVITY_MAX + 2, "the feed stays bounded: {}", act.len());
        // both reads of A.md are still named: as their own line or in an "earlier calls" line
        let n = named(&t);
        let lines = n.iter().filter(|e| e["tool"] == "note_read" && e["target"] == "A.md").count();
        let summed = n.iter().filter(|e| e["tool"] == "earlier" && e["targets"].as_array().unwrap().iter().any(|x| x == "A.md")).count();
        assert_eq!(lines + summed, 2, "both reads are still in the feed: {n:?}");
        assert!(lines >= 1, "agent b's read keeps its own line: {n:?}");
        // what no longer fits of agent a is summed up, not gone (refused calls leave first)
        let e = act.iter().find(|e| e["tool"] == "earlier").expect("agent a's calls are summed up, not gone");
        assert!(e["calls"].as_u64().unwrap() >= 50, "{e}");
        assert!(e["refused"].as_u64().unwrap() >= 1, "{e}");
        assert!(e["targets"].as_array().unwrap().iter().any(|x| x.as_str().is_some_and(|s| s.starts_with("search: apples"))), "{e}");
        assert!(act.iter().any(|x| x["tool"] == "vault_search" && x["target"].as_str().is_some_and(|s| s.starts_with("search: apples"))));
    }

    /// a refused call goes through the runtime's hook: Allow once lets that one call through
    /// and stores nothing, the next identical call is refused without a question (coalesced),
    /// both are counted for the session; Allow always (a new session) stores the smallest
    /// change and the session's later calls pass without a question
    #[test]
    fn mcp_server_a_refused_call_is_put_to_the_user() {
        use crate::mcp::denied::{Answer, Reply};
        drop(setup("refused", true));
        let t = {
            let root = base("refused").join("vault");
            fs::create_dir_all(root.join("Private")).unwrap();
            fs::write(root.join("Private/B.md"), "# B\n\nsecret words\n").unwrap();
            start("refused", true)
        };
        let id = t.rt.conf.vault_id.clone();
        let a = Access::from_cfg(&json!({"agentAccess": {"enabled": true, "vaults": {id.clone(): {"mode": "suggest", "exclude": ["Private"]}}}}));
        t.rt.apply(&a).unwrap();
        let read = |c: &mut C, n: u64| {
            c.send(json!({"jsonrpc":"2.0","id":n,"method":"tools/call","params":{"name":"note_read","arguments":{"path":"Private/B.md"}}}));
            c.recv().unwrap()
        };
        // Deny (NotShown here): the refusal as before, nothing stored
        let mut c0 = C::open(&t);
        c0.init();
        let r = read(&mut c0, 2);
        assert_eq!(r["result"]["isError"], true, "{r}");
        assert_eq!(t.denied.lock().unwrap().len(), 1, "the refusal was put to the user");
        assert!(t.stored.lock().unwrap().is_empty());
        drop(c0);
        // Allow once: exactly this call
        *t.reply.lock().unwrap() = Reply::Answer(Answer::AllowOnce);
        let mut c = C::open(&t);
        c.init();
        let r = read(&mut c, 2);
        assert_ne!(r["result"]["isError"], true, "{r}");
        assert!(r.to_string().contains("secret words"), "{r}");
        let r = read(&mut c, 3);
        assert_eq!(r["result"]["isError"], true, "Allow once covered one call only: {r}");
        let asked = t.denied.lock().unwrap().clone();
        assert_eq!(asked.len(), 2, "the identical refusal was not asked again: {asked:?}");
        assert!(asked[1].contains("\"Codex\" (self-reported)"), "{asked:?}");
        assert!(asked[1].contains("\"note_read\"") && asked[1].contains("\"Private/B.md\""), "{asked:?}");
        assert!(t.stored.lock().unwrap().is_empty(), "Allow once stores nothing");
        let cl = t.rt.clients();
        let me = cl.iter().find(|x| x["refused"] == 2).unwrap_or_else(|| panic!("no session with 2 refusals: {cl:?}"));
        assert_eq!(me["suppressed"], 1, "{me}");
        drop(c);
        // Allow always: the smallest change, stored; the session's next call needs no question
        *t.reply.lock().unwrap() = Reply::Answer(Answer::AllowAlways);
        let mut c2 = C::open(&t);
        c2.init();
        let r = read(&mut c2, 2);
        assert_ne!(r["result"]["isError"], true, "{r}");
        assert_eq!(
            *t.stored.lock().unwrap(),
            vec![crate::mcp::cfg::Change::Folders { vault: id.clone(), include: vec![], exclude: vec![] }]
        );
        let r = read(&mut c2, 3);
        assert_ne!(r["result"]["isError"], true, "{r}");
        assert_eq!(t.denied.lock().unwrap().len(), 3, "no further question");
        t.rt.apply(&access(&t, false, "read")).unwrap();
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
        // the hook's agent is connected (its one question); the claims ask nothing more
        let (_agent, tok) = agent(&t);
        let asked = t.asked.lock().unwrap().len();
        for (r, ok) in [(ours, true), (theirs, false)] {
            let mut c = C::open(&t);
            c.send(json!({ CLAIM_KEY: r, "token": tok }));
            assert_eq!(c.recv().unwrap()["ok"], ok);
            assert!(c.recv().is_none(), "one line, then closed");
        }
        assert_eq!(t.asked.lock().unwrap().len(), asked, "a claim is no session: nothing asked");
        assert_eq!(t.rt.tools.state().claims.pending().len(), 1);
        t.rt.stop();
    }

    /// an allowed session of this test process, as the bridge of an agent program (our
    /// parent), and the claim token written for it
    fn agent(t: &T) -> (C, String) {
        let mut c = C::open(t);
        assert!(c.init().get("result").is_some(), "allowed");
        let f = t.dir.join(sock::claim_token_name(&sock::sock_name(Some(&t.rt.conf.vault_id)), sock::ppid(std::process::id())));
        let tok = fs::read_to_string(&f).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
        (c, tok)
    }

    #[test]
    fn mcp_server_claim_lines_count_only_from_a_connected_agent() {
        let t = setup("claimnone", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        let ours = req(&t.root.join("A.md"), b"# A\n\napples\n");
        let try_line = |line: Value| {
            let mut c = C::open(&t);
            c.send(line);
            c.recv().unwrap()["ok"].clone()
        };
        // nobody connected: a claim counts neither bare nor with a made-up token
        assert_eq!(try_line(json!({ CLAIM_KEY: ours })), false);
        assert_eq!(try_line(json!({ CLAIM_KEY: ours, "token": "00112233445566778899aabbccddeeff" })), false);
        // an agent connected: a bare claim line still does not count
        let mut s = C::open(&t);
        assert!(s.init().get("result").is_some(), "allowed");
        assert_eq!(try_line(json!({ CLAIM_KEY: ours })), false);
        assert!(t.rt.tools.state().claims.pending().is_empty(), "nothing claimed");
        drop(s);
        t.rt.stop();
    }

    #[test]
    fn mcp_server_claim_token_is_made_on_allow_for_the_agent_and_goes_with_its_session() {
        let t = setup("claimtok", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        let (s, tok) = agent(&t);
        let f = t.dir.join(sock::claim_token_name(&sock::sock_name(Some(&t.rt.conf.vault_id)), sock::ppid(std::process::id())));
        assert_eq!(fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600, "the token file is private");
        assert!(tok.len() == 32 && tok.bytes().all(|b| b.is_ascii_hexdigit()), "128 random bits: {tok}");
        let ours = req(&t.root.join("A.md"), b"# A\n\napples\n");
        let line = |tok: &str| {
            let mut c = C::open(&t);
            c.send(json!({ CLAIM_KEY: ours, "token": tok }));
            c.recv().unwrap()
        };
        // another token: refused, and the answer says why
        let wrong: String = tok.chars().rev().collect();
        let a = line(&wrong);
        assert_eq!(a["ok"], false);
        assert_eq!(a["refused"], CLAIM_REFUSED_MSG);
        // the session's own token from a process its agent program started: taken, and the
        // activity feed shows it unverified, with the sending process and the session it came
        // through; the refused one is there too
        assert_eq!(line(&tok)["ok"], true);
        assert_eq!(t.rt.tools.state().claims.pending().len(), 1);
        let feed = t.rt.activity();
        assert!(
            feed.iter().any(|e| e["tool"] == "claim" && e["ok"] == true && e["client"] == "hook, claimed (unverified)"
                && e["from"].as_str().is_some_and(|f| f.ends_with("through the connection of Codex"))),
            "{feed:?}"
        );
        assert!(feed.iter().any(|e| e["tool"] == "claim" && e["ok"] == false && e["error"] == CLAIM_REFUSED_MSG), "{feed:?}");
        // the session ends: the file goes, the token counts no more
        drop(s);
        let end = Instant::now() + Duration::from_secs(5);
        while f.exists() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!f.exists(), "the token file goes with the session");
        assert_eq!(line(&tok)["ok"], false);
        assert_eq!(t.rt.tools.state().claims.pending().len(), 1, "nothing more claimed");
        t.rt.stop();
    }

    #[test]
    fn mcp_claim_token_counts_only_from_the_agent_programs_processes() {
        let tok = "ab".repeat(16);
        let c = ClaimTok { token: tok.clone(), agent: Some(4242), file: PathBuf::from("/nonexistent/claim") };
        assert!(c.admits(&tok, &[9, 4242, 7]), "a process the agent program started");
        assert!(!c.admits(&tok, &[9, 7]), "not started by the agent program");
        assert!(!c.admits(&"ac".repeat(16), &[4242]), "another token");
        assert!(!c.admits("", &[4242]), "no token");
        assert!(!c.admits(&tok[..31], &[4242]), "a shorter token");
    }

    #[test]
    fn mcp_pruned_proposals_get_a_line_in_the_activity_feed() {
        use opensidian_mcp_core::proposals::{Owner, ProposalKind, ProposalState};
        let t = setup("pruned", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        // one left open since long ago, one from now
        let (old, new) = {
            let mut st = t.rt.tools.state();
            let who = Owner::new("Codex", "gone");
            let old = st.proposals.propose_other(&who, ProposalKind::Props, "A.md", None, json!({}), None, 0).unwrap().id.clone();
            let new = st.proposals.propose_other(&who, ProposalKind::Props, "B.md", None, json!({}), None, now_ms()).unwrap().id.clone();
            (old, new)
        };
        let lines = |t: &T| t.rt.activity().into_iter().filter(|e| e["tool"] == "proposals").collect::<Vec<_>>();
        assert!(lines(&t).is_empty());
        t.rt.save_state();
        let got = lines(&t);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0]["ok"], true);
        assert_eq!(got[0]["pruned"], 1);
        assert_eq!(got[0]["expired"], 1);
        let note = got[0]["note"].as_str().unwrap();
        assert!(note.contains("expired") && note.contains("90 days"), "{note}");
        assert!(t.events.lock().unwrap().iter().any(|(n, v)| n == EV_ACTIVITY && v["tool"] == "proposals"), "the feed hears it");
        {
            let st = t.rt.tools.state();
            assert_eq!(st.proposals.get(&old).unwrap().state, ProposalState::Expired);
            assert!(st.proposals.get(&new).unwrap().state.is_open(), "a new one stays");
        }
        // nothing more removed, no further line
        t.rt.save_state();
        assert_eq!(lines(&t).len(), 1);
        t.rt.stop();
    }

    #[test]
    fn mcp_server_ingests_the_spool_for_its_vault_and_leaves_others() {
        let t = setup("spool", true);
        let spool = t.dir.with_file_name("spool");
        let mine = super::super::bridge::spool(&req(&t.root.join("A.md"), b"# A\n\napples\n"), &spool).unwrap();
        let other = super::super::bridge::spool(&req(Path::new("/elsewhere/N.md"), b"n"), &spool).unwrap();
        // access is off: nothing is taken, the spooled claims stay for later
        assert_eq!(t.rt.ingest_spool(&spool), 0);
        assert!(mine.exists() && other.exists());
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        assert_eq!(t.rt.ingest_spool(&spool), 1);
        assert!(!mine.exists());
        assert!(other.exists());
        assert_eq!(t.rt.tools.state().claims.pending().len(), 1);
        let feed = t.rt.activity();
        assert_eq!(feed.len(), 1, "{feed:?}");
        assert_eq!(feed[0]["tool"], "claim");
        assert!(feed[0]["from"].as_str().unwrap().contains("spool"), "{feed:?}");
        t.rt.stop();
    }

    #[test]
    fn mcp_claims_show_unverified_go_into_the_feed_and_need_access_on() {
        let t = setup("claimfeed", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        assert_eq!(claim_line(&t, &t.root.join("A.md"), b"# A\n\napples\n")["ok"], true);
        let pending = t.rt.tools.state().claims.pending().to_vec();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].client, "hook, claimed (unverified)");
        // the feed has the claim: who it says it is, the note, and the process that sent it
        let feed = t.rt.activity();
        let e = feed.iter().find(|e| e["tool"] == "claim").expect("a claim line in the activity feed");
        assert_eq!(e["client"], "hook, claimed (unverified)");
        assert_eq!(e["path"], "A.md");
        assert_eq!(e["ok"], true);
        let from = e["from"].as_str().unwrap();
        assert!(from.starts_with(&format!("process {}", std::process::id())), "{from}");
        // access off for the vault: claims are not taken
        t.rt.apply(&access(&t, false, "suggest")).unwrap();
        assert!(!t.rt.is_on());
        assert_eq!(t.rt.claim(&req(&t.root.join("A.md"), b"# A\n\napples\n"), "test"), None);
        assert_eq!(t.rt.tools.state().claims.pending().len(), 1, "nothing new");
        t.rt.stop();
    }

    #[test]
    fn mcp_claims_over_the_vault_rate_are_refused_and_noted_once() {
        let t = setup("claimrate", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        let r = req(&t.root.join("A.md"), b"# A\n\napples\n");
        for i in 0..CLAIMS_PER_MIN {
            assert!(t.rt.claim(&r, "test").is_some(), "claim {i}");
        }
        assert_eq!(t.rt.claim(&r, "test"), None);
        assert_eq!(t.rt.claim(&r, "test"), None);
        let feed = t.rt.activity();
        assert_eq!(feed.iter().filter(|e| e["tool"] == "claim" && e["ok"] == true).count(), CLAIMS_PER_MIN);
        assert_eq!(feed.iter().filter(|e| e["tool"] == "claim" && e["ok"] == false).count(), 1, "noted once");
        t.rt.stop();
    }

    /* ---- the watcher's provenance feed (Runtime::observe, mcp-design §11.6 / §11.9) ---- */

    const OLD: &str = "# A\n\napples\n";
    const NEW: &str = "# A\n\napples\npears from the agent\n";

    /// what watch_tick does for these notes: reconcile under the index lock (feed on),
    /// then hand the change to the runtime with the lock released
    fn watch(t: &T, modified: &[&str], added: &[&str]) -> crate::watcher::Change {
        let d = crate::watcher::Diff {
            modified: modified.iter().map(|s| s.to_string()).collect(),
            added: added.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        let c = {
            let mut ix = t.rt.index.lock().unwrap();
            crate::watcher::reconcile_with(&t.root, &d, &mut ix, true)
        };
        t.rt.observe(&c);
        c
    }

    /// (from, to, origin kind) of a note's overlay
    fn origins(t: &T, path: &str) -> Vec<(usize, usize, String)> {
        let p = opensidian_mcp_core::paths::VaultPath::parse(path).unwrap();
        let st = t.rt.tools.state();
        let prov = st.provenance(&p).unwrap_or_else(|| panic!("{path} is not tracked"));
        prov.segments(0..prov.len()).iter().map(|s| (s.from, s.to, s.origin.kind().to_string())).collect()
    }

    fn unknown_then(kind: &str) -> Vec<(usize, usize, String)> {
        let (a, b) = (OLD.chars().count(), NEW.chars().count());
        vec![(0, a, "unknown".into()), (a, b, kind.into())]
    }

    /// a claim line as the agent's hook sends it: with the token of a connected agent
    fn claim_line(t: &T, path: &Path, text: &[u8]) -> Value {
        let (_agent, tok) = agent(t);
        let mut c = C::open(t);
        c.send(json!({ CLAIM_KEY: req(path, text), "token": tok }));
        c.recv().unwrap()
    }

    #[test]
    fn mcp_watch_claim_then_outside_edit_of_an_untracked_note_claims_only_the_change() {
        let t = setup("wclaim1", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        // the agent writes A.md with its own tool; its hook claims before the watcher's tick
        fs::write(t.root.join("A.md"), NEW).unwrap();
        assert_eq!(claim_line(&t, &t.root.join("A.md"), NEW.as_bytes())["ok"], true);
        let c = watch(&t, &["A"], &[]);
        assert_eq!(c.modified, ["A"], "the outside edit is reported");
        assert_eq!(origins(&t, "A.md"), unknown_then("agent_claimed"));
        assert!(t.rt.tools.state().claims.pending().is_empty());
        // a brand-new note: the claim waits, the watcher's add matches it
        fs::write(t.root.join("Hooked.md"), NEW).unwrap();
        assert_eq!(claim_line(&t, &t.root.join("Hooked.md"), NEW.as_bytes())["ok"], true);
        assert_eq!(t.rt.tools.state().claims.pending().len(), 1, "nothing to match yet");
        watch(&t, &[], &["Hooked"]);
        assert!(t.rt.tools.state().claims.pending().is_empty());
        assert_eq!(origins(&t, "Hooked.md"), vec![(0, NEW.chars().count(), "agent_claimed".to_string())]);
        t.rt.stop();
    }

    #[test]
    fn mcp_watch_outside_edit_then_claim_of_an_untracked_note_claims_only_the_change() {
        let t = setup("wclaim2", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        fs::write(t.root.join("A.md"), NEW).unwrap();
        watch(&t, &["A"], &[]);
        assert_eq!(origins(&t, "A.md"), unknown_then("external"), "seen before the claim");
        assert_eq!(claim_line(&t, &t.root.join("A.md"), NEW.as_bytes())["ok"], true);
        assert_eq!(origins(&t, "A.md"), unknown_then("agent_claimed"));
        // and it is kept: state.json describes the claimed text
        let f = state_dir(&base("wclaim2").join("data"), &t.rt.conf.vault_id).join(STATE_FILE);
        assert!(fs::read_to_string(f).unwrap().contains("agent_claimed"));
        t.rt.stop();
    }

    #[test]
    fn mcp_watch_outside_edit_without_claim_is_external_only_on_changed_chars() {
        let t = setup("wext", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        fs::write(t.root.join("A.md"), NEW).unwrap();
        watch(&t, &["A"], &[]);
        assert_eq!(origins(&t, "A.md"), unknown_then("external"));
        // access off: the watcher feeds nothing
        t.rt.apply(&access(&t, false, "suggest")).unwrap();
        fs::write(t.root.join("A.md"), format!("{NEW}more\n")).unwrap();
        watch(&t, &["A"], &[]);
        assert_eq!(origins(&t, "A.md"), unknown_then("external"), "unchanged while off");
    }

    #[test]
    fn mcp_watch_note_edit_seen_by_the_watcher_stays_agent() {
        let t = setup("wown", true);
        crate::hist_test_vault(&t.root, &base("wown").join("hist"));
        t.rt.apply(&access(&t, true, "edit")).unwrap();
        let mut c = C::open(&t);
        c.init();
        let h = super::super::bridge::sha256_hex(OLD.as_bytes());
        c.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"note_edit","arguments":{
            "path":"A.md","base_hash":h,"hunks":[{"new_text":"pears from the agent\n","mode":"append"}]}}}));
        let r = c.recv().unwrap();
        assert_ne!(r["result"]["isError"], true, "{r}");
        assert_eq!(fs::read_to_string(t.root.join("A.md")).unwrap(), NEW);
        // the watcher's next tick sees the new mtime: the app's own write is no change
        let seen = watch(&t, &["A"], &[]);
        assert!(seen.is_empty(), "{seen:?}");
        // even reported with the old text before it, it is the core's own write
        t.rt.observe(&crate::watcher::Change {
            modified: vec!["A".into()],
            texts: vec![("A".into(), Some(OLD.into()), NEW.into())],
            ..Default::default()
        });
        assert_eq!(origins(&t, "A.md"), unknown_then("agent"));
        let p = opensidian_mcp_core::paths::VaultPath::parse("A.md").unwrap();
        let st = t.rt.tools.state();
        let prov = st.provenance(&p).unwrap();
        assert!(matches!(prov.origin_at(OLD.chars().count()),
            Some(opensidian_mcp_core::provenance::Origin::Agent { how: opensidian_mcp_core::provenance::AgentHow::Direct, .. })));
        drop(st);
        t.rt.stop();
    }

    #[test]
    fn mcp_watch_claim_recovers_the_previous_text_from_file_recovery() {
        let t = setup("wrec", true);
        let data = base("wrec").join("hist");
        let loc = |_: &Path| Some((data.clone(), "w1".to_string()));
        let fh = crate::filehist::FileHist::new();
        let p = opensidian_mcp_core::paths::VaultPath::parse("A.md").unwrap();
        // not open yet: nothing is read, nothing opened
        assert!(previous_version(&fh, &t.root, &p, "x").is_none());
        fh.opened(&t.root, &loc, Path::new("A.md")); // the version the app had
        fs::write(t.root.join("A.md"), NEW).unwrap();
        fh.external(&t.root, &loc, Path::new("A.md")); // the change, seen while access was off
        let now = super::super::bridge::sha256_hex(NEW.as_bytes());
        assert_eq!(previous_version(&fh, &t.root, &p, &now).as_deref(), Some(OLD));
        // fed into the claim: matched at once, only the change is claimed
        let claim = opensidian_mcp_core::provenance::Claim {
            id: String::new(), path: "A.md".into(), content_hash: now, ranges: None,
            client: "hook".into(), session: "cli".into(), note: None, at_ms: 0,
        };
        let (_, status) = t.rt.tools.state().submit_claim_recovering(&p, Some(NEW), Some(OLD), claim, now_ms());
        assert_eq!(status.as_str(), "matched");
        assert_eq!(origins(&t, "A.md"), unknown_then("agent_claimed"));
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

    /// vault A on, vault B off (each its own process in the app; here two runtimes): B serves
    /// nothing, not its own socket and not the default one, and an initialize to A's works
    #[test]
    fn mcp_server_serves_only_the_vaults_switched_on() {
        let (a, b) = (setup("isoA", true), setup("isoB", true));
        let key_a = super::super::cfg::Key { id: a.rt.conf.vault_id.clone(), folder: a.rt.conf.folder.clone() };
        assert!(key_a.folder.is_some(), "the test dir has a folder identity");
        let both = Access::from_cfg(&json!({"agentAccess": {"enabled": true, "vaults": {
            a.rt.conf.vault_id.clone(): {"folder": key_a.folder.clone().unwrap(), "served": true}
        }}}));
        a.rt.apply(&both).unwrap();
        b.rt.apply(&both).unwrap();
        assert!(a.rt.is_on() && !a.rt.sockets().is_empty());
        assert!(!b.rt.is_on(), "vault B was never switched on");
        assert!(b.rt.sockets().is_empty());
        assert!(!b.dir.join(sock::sock_name(Some(&b.rt.conf.vault_id))).exists());
        assert!(!b.dir.join(sock::SOCK_NAME).exists());
        let mut c = C::open(&a);
        assert!(c.init()["result"]["protocolVersion"].is_string());
        // the master switch on with no entry for B: still nothing
        b.rt.apply(&Access::from_cfg(&json!({"agentAccess": {"enabled": true}}))).unwrap();
        assert!(!b.rt.is_on());
        // A's entry bound to another folder at A's path: A stops
        a.rt.apply(&Access::from_cfg(&json!({"agentAccess": {"enabled": true, "vaults": {
            a.rt.conf.vault_id.clone(): {"folder": "1:1", "served": true}
        }}}))).unwrap();
        assert!(!a.rt.is_on(), "an entry of another folder does not serve this one");
    }

    /* ---- TCP (Streamable HTTP) ---- */

    const TOK: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";

    /// vault `t` served, TCP on (auto port, 127.0.0.1) with TOK
    fn tcp_access(t: &T, tcp: Value) -> Access {
        let mut e = json!({"folder": t.rt.conf.folder.clone().expect("folder identity"), "served": true, "mode": "suggest",
            "tcp": {"on": true, "token": TOK}});
        for (k, v) in tcp.as_object().unwrap() {
            e["tcp"][k] = v.clone();
        }
        Access::from_cfg(&json!({"agentAccess": {"enabled": true, "vaults": {t.rt.conf.vault_id.clone(): e}}}))
    }

    struct Resp {
        status: u16,
        head: String,
        body: Vec<u8>,
    }

    impl Resp {
        fn header(&self, name: &str) -> Option<String> {
            self.head.lines().skip(1).find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_string())
            })
        }
        fn json(&self) -> Value {
            serde_json::from_slice(&self.body).unwrap_or(Value::Null)
        }
    }

    /// one request on a fresh connection (Connection: close); None = no answer at all
    fn http(addr: std::net::SocketAddr, raw: &[u8]) -> Option<Resp> {
        let mut s = std::net::TcpStream::connect(addr).ok()?;
        s.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        s.write_all(raw).ok()?;
        let mut all = Vec::new();
        let _ = s.read_to_end(&mut all);
        let i = all.windows(4).position(|w| w == b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(&all[..i]).into_owned();
        let status = head.split(' ').nth(1)?.parse().ok()?;
        Some(Resp { status, head, body: all[i + 4..].to_vec() })
    }

    fn post(addr: std::net::SocketAddr, extra: &str, body: &Value) -> Resp {
        let b = body.to_string();
        let raw = format!(
            "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nConnection: close\r\n{extra}Content-Length: {}\r\n\r\n{b}",
            b.len()
        );
        http(addr, raw.as_bytes()).expect("an answer")
    }

    fn bearer() -> String {
        format!("Authorization: Bearer {TOK}\r\n")
    }

    fn init_msg() -> Value {
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"Codex","version":"1"}}})
    }

    #[test]
    fn mcp_tcp_listens_on_loopback_only_while_on_and_next_to_the_socket() {
        let t = setup("tcplife", true);
        t.rt.apply(&tcp_access(&t, json!({}))).unwrap();
        let addrs = t.rt.tcp_addrs();
        assert!(!addrs.is_empty(), "TCP on: listening");
        for a in &addrs {
            assert!(a.ip().is_loopback(), "{a}");
            assert!(super::super::cfg::PORT_AUTO.contains(&a.port()), "auto port from the documented range: {a}");
        }
        assert!(!t.rt.sockets().is_empty(), "the socket is still served");
        // TCP off, vault still served: the listener goes, the socket stays
        t.rt.apply(&tcp_access(&t, json!({"on": false}))).unwrap();
        assert!(t.rt.tcp_addrs().is_empty());
        assert!(!t.rt.sockets().is_empty());
        // a user-set port. The "nothing accepts" checks use a port outside the auto range,
        // so a parallel test that takes the next free auto port cannot answer them.
        let port = loop {
            let p = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            if !super::super::cfg::PORT_AUTO.contains(&p) {
                break p;
            }
        };
        t.rt.apply(&tcp_access(&t, json!({"port": port}))).unwrap();
        let a = *t.rt.tcp_addrs().iter().find(|a| a.port() == port).unwrap_or_else(|| panic!("{:?}", t.rt.tcp_addrs()));
        assert!(std::net::TcpStream::connect(a).is_ok(), "listening on {a}");
        // TCP off again: the port closes
        t.rt.apply(&tcp_access(&t, json!({"on": false, "port": port}))).unwrap();
        assert!(t.rt.tcp_addrs().is_empty());
        assert!(std::net::TcpStream::connect(a).is_err(), "nothing accepts on {a}");
        assert!(!t.rt.sockets().is_empty());
        t.rt.apply(&tcp_access(&t, json!({"port": port}))).unwrap();
        assert!(t.rt.tcp_addrs().iter().any(|a| a.port() == port), "{:?}", t.rt.tcp_addrs());
        // no token stored: no listener (a port nobody can use is not opened)
        t.rt.apply(&tcp_access(&t, json!({"token": ""}))).unwrap();
        assert!(t.rt.tcp_addrs().is_empty());
        // the master switch off closes the port too
        t.rt.apply(&tcp_access(&t, json!({"port": port}))).unwrap();
        let a = *t.rt.tcp_addrs().iter().find(|a| a.port() == port).unwrap_or_else(|| panic!("{:?}", t.rt.tcp_addrs()));
        t.rt.apply(&Access::from_cfg(&json!({"agentAccess": {"enabled": false}}))).unwrap();
        assert!(t.rt.tcp_addrs().is_empty() && std::net::TcpStream::connect(a).is_err());
    }

    #[test]
    fn mcp_tcp_needs_the_token_before_anything_is_asked() {
        let t = setup("tcpauth", true);
        t.rt.apply(&tcp_access(&t, json!({}))).unwrap();
        let a = t.rt.tcp_addrs()[0];
        let r = post(a, "", &init_msg());
        assert_eq!(r.status, 401);
        assert!(r.header("WWW-Authenticate").unwrap_or_default().starts_with("Bearer"), "{}", r.head);
        assert!(r.header("Mcp-Session-Id").is_none());
        assert_eq!(post(a, &format!("Authorization: Bearer {}\r\n", "0".repeat(64)), &init_msg()).status, 401, "wrong token");
        // the token in the URL is not taken
        let b = init_msg().to_string();
        let q = format!("POST /mcp?access_token={TOK} HTTP/1.1\r\nHost: {a}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{b}", b.len());
        assert_eq!(http(a, q.as_bytes()).unwrap().status, 401);
        // a page in a browser: refused for its Origin, a rebound name for its Host
        assert_eq!(post(a, &format!("{}Origin: https://evil.example\r\n", bearer()), &init_msg()).status, 403);
        let rb = format!("POST /mcp HTTP/1.1\r\nHost: evil.example:{}\r\n{}Connection: close\r\nContent-Length: {}\r\n\r\n{b}", a.port(), bearer(), b.len());
        assert_eq!(http(a, rb.as_bytes()).unwrap().status, 403);
        assert!(t.asked.lock().unwrap().is_empty(), "nothing reached the user");
        assert!(t.rt.clients().is_empty());
    }

    #[test]
    fn mcp_tcp_token_then_consent_then_a_server_made_session() {
        let t = setup("tcpok", true);
        t.rt.apply(&tcp_access(&t, json!({}))).unwrap();
        let a = t.rt.tcp_addrs()[0];
        // the client does not pick the session id
        assert_eq!(post(a, &format!("{}Mcp-Session-Id: mine\r\n", bearer()), &init_msg()).status, 400);
        assert!(t.asked.lock().unwrap().is_empty());
        let r = post(a, &bearer(), &init_msg());
        assert_eq!(r.status, 200, "{}", r.head);
        assert!(r.json()["result"]["protocolVersion"].is_string(), "{:?}", r.json());
        assert!(r.head.to_ascii_lowercase().find("access-control-").is_none(), "no CORS: {}", r.head);
        let sid = r.header("Mcp-Session-Id").expect("a session id");
        assert_eq!(sid.len(), 64);
        {
            let asked = t.asked.lock().unwrap();
            assert_eq!(asked.len(), 1, "one native question for the connection");
            assert!(asked[0].starts_with("AgentConnect"), "{}", asked[0]);
            assert!(asked[0].contains("Codex") && asked[0].contains("127.0.0.1") && asked[0].contains("TCP"), "names client and remote address: {}", asked[0]);
            assert!(!asked[0].contains(TOK));
        }
        assert_eq!(t.rt.clients().len(), 1);
        let s = format!("{}Mcp-Session-Id: {sid}\r\nMCP-Protocol-Version: 2025-06-18\r\n", bearer());
        assert_eq!(post(a, &s, &json!({"jsonrpc":"2.0","method":"notifications/initialized"})).status, 202);
        let l = post(a, &s, &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
        assert_eq!(l.status, 200);
        assert_eq!(l.json()["result"]["tools"].as_array().map(Vec::len), Some(20), "{:?}", l.json());
        // every request wants the token, the session id alone is nothing
        assert_eq!(post(a, &format!("Mcp-Session-Id: {sid}\r\n"), &json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})).status, 401);
        // an unknown session, another protocol version
        assert_eq!(post(a, &format!("{}Mcp-Session-Id: {}\r\n", bearer(), "e".repeat(64)), &json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})).status, 404);
        assert_eq!(post(a, &format!("{}Mcp-Session-Id: {sid}\r\nMCP-Protocol-Version: 1999-01-01\r\n", bearer()), &json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})).status, 400);
        // a call before a session: no tool runs
        assert_eq!(post(a, &bearer(), &json!({"jsonrpc":"2.0","id":4,"method":"tools/list"})).status, 400);
        // DELETE ends the session
        let d = format!("DELETE /mcp HTTP/1.1\r\nHost: {a}\r\n{s}Connection: close\r\n\r\n");
        assert!(matches!(http(a, d.as_bytes()).unwrap().status, 200 | 204));
        assert!(t.rt.clients().is_empty());
        assert_eq!(post(a, &s, &json!({"jsonrpc":"2.0","id":5,"method":"tools/list"})).status, 404);
        // revoking from Settings ends a TCP session like a socket one
        let sid2 = post(a, &bearer(), &init_msg()).header("Mcp-Session-Id").unwrap();
        let id = t.rt.clients()[0]["id"].as_u64().unwrap();
        assert!(t.rt.revoke(id));
        assert_eq!(post(a, &format!("{}Mcp-Session-Id: {sid2}\r\n", bearer()), &json!({"jsonrpc":"2.0","id":6,"method":"tools/list"})).status, 404);
    }

    #[test]
    fn mcp_tcp_session_writes_under_the_agent_name() {
        let t = setup("tcpby", true);
        t.rt.apply(&tcp_access(&t, json!({}))).unwrap();
        let r = post(t.rt.tcp_addrs()[0], &bearer(), &init_msg());
        assert_eq!(r.status, 200, "{}", r.head);
        let st = t.rt.st();
        let agents: Vec<String> = st.tsess.values().map(|s| s.work.lock().unwrap().host.agent.clone()).collect();
        assert_eq!(agents, vec!["agent:Codex".to_string()]);
    }

    #[test]
    fn mcp_tcp_denied_consent_makes_no_session() {
        let t = setup("tcpdeny", false);
        t.rt.apply(&tcp_access(&t, json!({}))).unwrap();
        let r = post(t.rt.tcp_addrs()[0], &bearer(), &init_msg());
        assert_eq!(r.json()["error"]["code"], DENIED, "{:?}", r.json());
        assert!(r.header("Mcp-Session-Id").is_none());
        assert_eq!(t.asked.lock().unwrap().len(), 1);
        assert!(t.rt.clients().is_empty());
    }

    #[test]
    fn mcp_tcp_limits_questions_bodies_and_heads() {
        let t = setup("tcplim", true);
        t.rt.apply(&tcp_access(&t, json!({}))).unwrap();
        let a = t.rt.tcp_addrs()[0];
        // a flood of initializes: the native question is asked a bounded number of times
        let mut codes = Vec::new();
        for _ in 0..super::super::http::LIMITS.consent_per_min + 2 {
            codes.push(post(a, &bearer(), &init_msg()).status);
        }
        assert!(codes.contains(&429), "{codes:?}");
        assert!(t.asked.lock().unwrap().len() <= super::super::http::LIMITS.consent_per_min);
        // a big body before a session; a big head
        let big = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"pad": "x".repeat(super::super::http::LIMITS.body_init)}});
        assert_eq!(post(a, &bearer(), &big).status, 413);
        let head = format!("POST /mcp HTTP/1.1\r\nHost: {a}\r\nX-Pad: {}\r\n\r\n", "y".repeat(super::super::http::LIMITS.header_bytes));
        assert_eq!(http(a, head.as_bytes()).map(|r| r.status), Some(431));
        // other paths and methods
        assert_eq!(http(a, format!("GET /other HTTP/1.1\r\nHost: {a}\r\n{}Connection: close\r\n\r\n", bearer()).as_bytes()).unwrap().status, 404);
        assert_eq!(http(a, format!("PUT /mcp HTTP/1.1\r\nHost: {a}\r\n{}Connection: close\r\nContent-Length: 0\r\n\r\n", bearer()).as_bytes()).unwrap().status, 405);
        // connections per vault: idle ones past the cap are not served
        let held: Vec<_> = (0..super::super::http::LIMITS.conns).map(|_| std::net::TcpStream::connect(a).unwrap()).collect();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let over = http(a, format!("POST /mcp HTTP/1.1\r\nHost: {a}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").as_bytes());
        assert!(over.as_ref().map_or(true, |r| r.status == 503), "over the cap: {:?}", over.map(|r| r.status));
        drop(held);
    }

    #[test]
    fn mcp_tcp_silent_connections_cannot_keep_an_agent_out() {
        let t = setup("tcpsilent", true);
        t.rt.apply(&tcp_access(&t, json!({}))).unwrap();
        let a = t.rt.tcp_addrs()[0];
        // connections that never show the token: as many as the vault has slots, one half
        // silent, one half a head that never ends
        let mut held: Vec<_> = (0..super::super::http::LIMITS.conns).map(|_| std::net::TcpStream::connect(a).unwrap()).collect();
        for s in held.iter_mut().step_by(2) {
            let _ = s.write_all(format!("POST /mcp HTTP/1.1\r\nHost: {a}\r\n").as_bytes());
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        // the agent with the token gets in within a few seconds, while they are still open
        let t0 = std::time::Instant::now();
        let status = loop {
            let s = post(a, &bearer(), &init_msg()).status;
            if s != 503 || t0.elapsed() > std::time::Duration::from_secs(7) {
                break s;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        };
        assert_eq!(status, 200, "kept out for {:?}", t0.elapsed());
        assert!(t0.elapsed() < std::time::Duration::from_secs(7));
        drop(held);
    }

    #[test]
    fn mcp_tcp_network_bind_needs_its_flag() {
        let t = setup("tcpnet", true);
        // a non-loopback address without "network": stays on loopback
        t.rt.apply(&tcp_access(&t, json!({"bind": "0.0.0.0"}))).unwrap();
        let addrs = t.rt.tcp_addrs();
        assert!(!addrs.is_empty() && addrs.iter().all(|a| a.ip().is_loopback()), "{addrs:?}");
    }

    /// vault A served with TCP, vault B not: B listens on no port, even with TCP on in its
    /// own (unserved) entry, and its port is not A's
    #[test]
    fn mcp_tcp_serves_only_the_vaults_switched_on() {
        let (a, b) = (setup("tcpisoA", true), setup("tcpisoB", true));
        let mut v = json!({"agentAccess": {"enabled": true, "vaults": {
            a.rt.conf.vault_id.clone(): {"folder": a.rt.conf.folder.clone().unwrap(), "served": true, "tcp": {"on": true, "token": TOK}},
            b.rt.conf.vault_id.clone(): {"folder": b.rt.conf.folder.clone().unwrap(), "served": false, "tcp": {"on": true, "token": TOK}}
        }}});
        let acc = Access::from_cfg(&v);
        a.rt.apply(&acc).unwrap();
        b.rt.apply(&acc).unwrap();
        assert!(!a.rt.tcp_addrs().is_empty());
        assert!(b.rt.tcp_addrs().is_empty() && b.rt.sockets().is_empty() && !b.rt.is_on());
        // an initialize on A's port is a question about A, never about B
        let r = post(a.rt.tcp_addrs()[0], &bearer(), &init_msg());
        assert_eq!(r.status, 200);
        assert!(a.asked.lock().unwrap()[0].contains(&a.root.to_string_lossy().into_owned()));
        assert!(b.asked.lock().unwrap().is_empty());
        // the master switch on, B with no entry at all: nothing
        v["agentAccess"]["vaults"].as_object_mut().unwrap().remove(&b.rt.conf.vault_id);
        b.rt.apply(&Access::from_cfg(&v)).unwrap();
        assert!(b.rt.tcp_addrs().is_empty());
    }

    /// Agent access is listed with the core plugins, but its on/off lives only in the app config: a vault
    /// whose own .obsidian/core-plugins.json says "agent-access": true (copied, synced, shared) is not
    /// served on the socket or over TCP, and the file is left as it was
    #[test]
    fn mcp_vault_core_plugins_json_does_not_switch_agent_access_on() {
        let t = setup("corejson", true);
        let core = t.root.join(".obsidian").join("core-plugins.json");
        let text = r#"{"agent-access":true,"agentAccess":{"enabled":true,"served":true,"tcp":{"on":true,"token":"x"}}}"#;
        fs::write(&core, text).unwrap();
        // the master switch on, no app-config entry for this vault
        t.rt.apply(&Access::from_cfg(&json!({"agentAccess": {"enabled": true}}))).unwrap();
        assert!(!t.rt.is_on(), "core-plugins.json is not a source of agent access");
        assert!(t.rt.sockets().is_empty());
        assert!(!t.dir.join(sock::sock_name(Some(&t.rt.conf.vault_id))).exists());
        assert!(!t.dir.join(sock::SOCK_NAME).exists());
        assert!(t.rt.tcp_addrs().is_empty(), "no TCP port either");
        // an app-config entry of this vault that is off: still nothing, whatever the vault file says
        t.rt.apply(&Access::from_cfg(&json!({"agentAccess": {"enabled": true, "vaults": {
            t.rt.conf.vault_id.clone(): {"folder": t.rt.conf.folder.clone().unwrap(), "served": false, "tcp": {"on": true, "token": TOK}}
        }}}))).unwrap();
        assert!(!t.rt.is_on() && t.rt.sockets().is_empty() && t.rt.tcp_addrs().is_empty());
        // a restart reads the vault from scratch: still not served, and the vault file is untouched
        let t2 = start("corejson", true);
        t2.rt.apply(&Access::from_cfg(&json!({"agentAccess": {"enabled": true}}))).unwrap();
        assert!(!t2.rt.is_on() && t2.rt.tcp_addrs().is_empty());
        assert!(t.asked.lock().unwrap().is_empty() && t2.asked.lock().unwrap().is_empty(), "nothing was even asked");
        assert_eq!(fs::read_to_string(&core).unwrap(), text);
    }

    #[test]
    fn mcp_edit_refused_without_file_recovery_is_told_and_in_the_feed() {
        // File recovery is off for this vault: the edit is refused, the agent is told why,
        // the feed has the refused call, and the note is untouched
        let t = setup("froff", true);
        t.rt.apply(&access(&t, true, "edit")).unwrap();
        let mut c = C::open(&t);
        c.init();
        let h = super::super::bridge::sha256_hex(OLD.as_bytes());
        c.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"note_edit","arguments":{
            "path":"A.md","base_hash":h,"hunks":[{"new_text":"pears from the agent\n","mode":"append"}]}}}));
        let r = c.recv().unwrap();
        assert_eq!(r["result"]["isError"], true, "{r}");
        assert!(r.to_string().contains("File recovery must be on for agent edits in this vault"), "{r}");
        assert_eq!(fs::read_to_string(t.root.join("A.md")).unwrap(), OLD);
        let act = t.rt.activity();
        let last = act.last().unwrap();
        assert_eq!(last["tool"], "note_edit");
        assert_eq!(last["ok"], false);
        assert!(last["error"].to_string().contains("File recovery must be on"), "{last}");
        t.rt.stop();
    }

    /* ---- limits of the socket transport (connections, lines before consent, state writes) ---- */

    /// the vault's socket takes 32 connections; one more is answered at once with a busy error
    /// and closed (no worker thread for it), and a slot is free again when a connection ends
    #[test]
    fn mcp_server_socket_connections_are_capped_with_a_busy_answer() {
        let t = setup("conns", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        let held: Vec<C> = (0..32).map(|_| C::open(&t)).collect();
        let mut extra = C::open(&t);
        let t0 = std::time::Instant::now();
        let r = extra.recv().expect("the connection over the cap gets an answer");
        assert!(t0.elapsed() < std::time::Duration::from_secs(1), "answered at once");
        assert_eq!(r["error"]["code"], -32000, "{r}");
        assert!(r["error"]["message"].as_str().unwrap_or("").contains("too many agent connections"), "{r}");
        assert!(extra.recv().is_none(), "and closed");
        drop(held);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let mut c = C::open(&t);
        let v = c.init();
        assert!(v.get("result").is_some(), "a slot is free again: {v}");
        t.rt.stop();
    }

    /// connection questions of a vault are few at once: while a client's question is up the
    /// same client again, and a third client while two are up, get a busy answer at once
    /// (not the No of a denied connection) and nothing more is asked; once answered the client
    /// may ask again, up to a few times a minute
    #[test]
    fn mcp_server_connection_questions_are_few_at_once_and_busy_is_not_a_no() {
        use std::sync::atomic::AtomicUsize;
        use std::time::{Duration as D, Instant as I};
        let t = setup("lane", true);
        let asked = Arc::new(AtomicUsize::new(0));
        let (answer, held) = std::sync::mpsc::channel::<bool>();
        let held = Arc::new(Mutex::new(held));
        let (n, h) = (Arc::clone(&asked), Arc::clone(&held));
        let conf = Conf {
            root: t.root.clone(),
            vault_id: t.rt.conf.vault_id.clone(),
            folder: t.rt.conf.folder.clone(),
            sock_dir: base("lane").join("s2"),
            uid: sock::uid(),
            // every question is held until the test answers it
            ask: Arc::new(move |_: consent::Kind, _: consent::Question| {
                n.fetch_add(1, Ordering::SeqCst);
                h.lock().unwrap().recv().unwrap_or(false)
            }),
            ask_denied: Arc::new(|_: consent::Question| crate::mcp::denied::Reply::NotShown),
            persist: Arc::new(|_: Vec<crate::mcp::cfg::Change>| Ok(())),
            events: Arc::new(|_: &str, _: &Value| {}),
            state_dir: None,
        };
        let rt = Runtime::new(conf, Arc::new(Mutex::new(Index::build(&t.root))), Arc::new(Shared::default()));
        rt.apply(&access(&t, true, "suggest")).unwrap();
        let open = |name: &str| {
            let s = UnixStream::connect(&rt.sockets()[0]).unwrap();
            s.set_read_timeout(Some(D::from_secs(3))).unwrap();
            let mut c = C { w: s.try_clone().unwrap(), r: BufReader::new(s) };
            c.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":name,"version":"1"}}}));
            c
        };
        let wait_asked = |k: usize| {
            let t0 = I::now();
            while asked.load(Ordering::SeqCst) < k && t0.elapsed() < D::from_secs(5) {
                std::thread::sleep(D::from_millis(20));
            }
            assert_eq!(asked.load(Ordering::SeqCst), k, "questions asked");
        };
        let busy = |c: &mut C, why: &str| {
            let t0 = I::now();
            let r = c.recv().unwrap_or_else(|| panic!("{why}: no answer (still waiting for a question)"));
            assert!(t0.elapsed() < D::from_secs(1), "{why}: answered at once");
            assert_ne!(r["error"]["code"], DENIED, "{why}: busy is not a No: {r}");
            assert!(r["error"]["code"].is_i64() && r.get("result").is_none(), "{why}: {r}");
            assert!(r["error"]["message"].as_str().unwrap_or("").contains("busy"), "{why}: {r}");
            assert!(c.recv().is_none(), "{why}: and closed");
        };
        let mut a = open("Codex");
        wait_asked(1);
        let mut b = open("Codex");
        busy(&mut b, "the same client while its question is up");
        let mut c = open("Claude");
        wait_asked(2);
        let mut d = open("Other");
        busy(&mut d, "a third client while two questions are up");
        std::thread::sleep(D::from_millis(200));
        assert_eq!(asked.load(Ordering::SeqCst), 2, "nothing more was asked");
        answer.send(true).unwrap();
        answer.send(true).unwrap();
        assert!(a.recv().unwrap().get("result").is_some(), "the held question was answered Allow");
        assert!(c.recv().unwrap().get("result").is_some(), "the held question was answered Allow");
        // answered: the client may ask again (an Allow does not count, a No does: three a minute)
        for k in 3..=5 {
            let mut e = open("Codex");
            wait_asked(k);
            answer.send(false).unwrap();
            assert_eq!(e.recv().unwrap()["error"]["code"], DENIED, "a No stays a No");
        }
        let mut f = open("Codex");
        busy(&mut f, "the same client after three Nos in a minute");
        assert_eq!(asked.load(Ordering::SeqCst), 5);
        drop((a, c));
        rt.stop();
    }

    /// before a connection is allowed its lines are short (64 KiB, not the session's 16 MiB)
    /// and must arrive whole soon: an over-long, a missing or a dribbled first line ends it
    #[test]
    fn mcp_server_lines_before_consent_are_short_and_soon() {
        use std::io::{Read, Write};
        let t = setup("prelim", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        let open = || {
            let s = UnixStream::connect(&t.rt.sockets()[0]).unwrap();
            s.set_read_timeout(Some(std::time::Duration::from_secs(6))).unwrap();
            s
        };
        // closed = EOF or reset; still open = the read times out
        let closed = |s: &mut UnixStream| {
            let mut b = [0u8; 64];
            match s.read(&mut b) {
                Ok(0) => true,
                Ok(_) => false,
                Err(e) => !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut),
            }
        };
        // over-long: 256 KiB without a newline
        let mut s = open();
        let _ = s.write_all(&vec![b'a'; 256 * 1024]);
        assert!(closed(&mut s), "an over-long line before consent ends the connection");
        // nothing sent at all
        let mut s = open();
        let t0 = std::time::Instant::now();
        assert!(closed(&mut s), "a silent connection is closed");
        assert!(t0.elapsed() < std::time::Duration::from_secs(4), "soon: {:?}", t0.elapsed());
        // a byte every 300 ms: the line has a deadline as a whole, not per read
        let mut s = open();
        let t0 = std::time::Instant::now();
        while t0.elapsed() < std::time::Duration::from_secs(5) && s.write_all(b"{").is_ok() {
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        assert!(t0.elapsed() < std::time::Duration::from_secs(5), "a dribbled line is cut");
        // an allowed session still takes long lines (a note_edit of a big note)
        let mut c = C::open(&t);
        c.init();
        let big = "x".repeat(200 * 1024);
        c.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"vault_search","arguments":{"query": big}}}));
        let r = c.recv().expect("an answer to a 200 KiB line in a session");
        assert_eq!(r["id"], 2, "{r}");
        t.rt.stop();
    }

    /// a burst of state changes does not rewrite state.json each time: the first few go out,
    /// the rest are written together a moment later, and the last change always lands (stop
    /// writes a pending one at once)
    #[test]
    fn mcp_server_state_writes_are_paced_and_the_last_change_lands() {
        let t = setup("pace", true);
        t.rt.apply(&access(&t, true, "suggest")).unwrap();
        let f = state_dir(&base("pace").join("data"), &t.rt.conf.vault_id).join(STATE_FILE);
        let change = |i: usize| {
            let path = format!("P{i}.md");
            let p = opensidian_mcp_core::paths::VaultPath::parse(&path).unwrap();
            let claim = opensidian_mcp_core::provenance::Claim {
                id: String::new(), path, content_hash: super::super::bridge::sha256_hex(NEW.as_bytes()), ranges: None,
                client: "hook".into(), session: "cli".into(), note: None, at_ms: 0,
            };
            let (_, status) = t.rt.tools.state().submit_claim_recovering(&p, Some(NEW), Some(OLD), claim, now_ms());
            assert_eq!(status.as_str(), "matched");
            t.rt.save_state();
        };
        let latest = || t.rt.tools.state().to_json().to_string();
        let t0 = std::time::Instant::now();
        for i in 0..20 {
            change(i);
        }
        if t0.elapsed() < std::time::Duration::from_millis(800) {
            assert_ne!(fs::read_to_string(&f).unwrap(), latest(), "20 saves at once are not 20 writes");
        }
        let mut landed = false;
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if fs::read_to_string(&f).unwrap() == latest() {
                landed = true;
                break;
            }
        }
        assert!(landed, "the paced write lands within a few seconds");
        // a burst cut short by stop: nothing is lost
        for i in 20..40 {
            change(i);
        }
        t.rt.stop();
        assert_eq!(fs::read_to_string(&f).unwrap(), latest(), "stop writes what is pending");
    }
}
