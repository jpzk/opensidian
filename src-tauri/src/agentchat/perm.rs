// SPDX-License-Identifier: GPL-3.0-or-later
/*! agent-core feature 4: permissions embedded in the chat (design/agent-design.md §3).

A tool call the Agent's policy refuses reaches `Ask` (tools.rs, through mcp-core's DeniedHook) on
the loop thread. `asker` opens a PENDING request here — Rust only — and blocks that thread until
the request is answered, the run is stopped, or the TTL passes (= Decline):

  pending = {nonce, session, window, vault, tool, args_hash, grants, created, state, stop}
  nonce     = 128 bits from the OS RNG, hex
  args_hash = sha256(tool + "\n" + canonical JSON of the args: keys sorted, no spaces), hex

The page gets ONE card event (`agentchat:ev` {kind:"perm"}): tool, target, a bounded args preview,
a diff for writes (from the call's own hunks / content), the grant labels, `nonce`, `argsHash`.

`answer` (the command agentchat_perm_answer) accepts only a request whose nonce matches, whose
session is the given session, whose window is the CALLING window (from the IPC, never an
argument), whose args_hash matches (constant-time), within the TTL, not already being confirmed.
Anything else is refused, logged (`[agentchat] perm: rejected …`) and the request stays pending.
The first accepted answer removes it: single use, no replay, no answer for another session or
for other arguments.

- Allow once  -> Decision::AllowOnce (the call runs once with the grants, nothing stored)
- Decline     -> Decision::Deny (tools.rs turns it into the tool error tools::DECLINED)
- Always allow -> state Confirming; the command shows ONE native consent window (consent.rs,
  default Cancel); only its Allow stores the grants (cfg Change::GrantAdd) + the audit line
  `[agentchat] grant <vault> <grant>` + a toast, then Decision::AllowAlways. Cancel = nothing
  stored, the card stays. A request without grants (websearch.rs) refuses this answer.

Nothing here is ever read from a session file or the vault.
*/
use super::{cfg, cmds};
use super::run::Emit;
use super::tools::{Ask, Asked, Notify, Stop};
use opensidian_mcp_core::policy::Grant;
use opensidian_mcp_core::protocol::Decision;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// how long a card waits for an answer
pub const TTL: Duration = Duration::from_secs(10 * 60);
/// the args preview and the diff, in chars each
pub const PREVIEW_MAX: usize = 4000;
/// open requests over all sessions (a model looping on refused calls cannot grow the table)
pub const MAX_PENDING: usize = 64;

/// what the card's buttons send
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    AllowOnce,
    Decline,
    AlwaysAllow,
}

impl Answer {
    pub fn parse(s: &str) -> Option<Answer> {
        match s {
            "allow_once" => Some(Answer::AllowOnce),
            "decline" => Some(Answer::Decline),
            "always_allow" => Some(Answer::AlwaysAllow),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Waiting,
    /// Always allow pressed, the native window is open: every other answer is refused
    Confirming,
    Done(Decision),
}

struct Entry {
    nonce: String,
    session: String,
    window: String,
    vault: String,
    tool: String,
    target: Option<String>,
    args_hash: String,
    grants: Vec<Grant>,
    created: Instant,
    state: State,
    stop: Arc<Stop>,
}

/// what an accepted answer leads to
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Allow once / Decline: the loop resumes
    Done,
    /// Always allow: ask the native window, then call `confirmed`
    Confirm { vault: String, tool: String, target: Option<String>, grants: Vec<Grant> },
}

/// the pending requests. One table per app (`table()`); tests make their own.
pub struct Table {
    m: Mutex<Vec<Entry>>,
    ttl: Duration,
}

static TABLE: LazyLock<Table> = LazyLock::new(|| Table::new(TTL));

pub fn table() -> &'static Table {
    &TABLE
}

fn reject(why: &str) -> String {
    eprintln!("[agentchat] perm: rejected {why}");
    format!("agent: permission answer rejected ({why})")
}

/// equal length and equal bytes, without an early exit on the first difference
pub fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Table {
    pub fn new(ttl: Duration) -> Table {
        Table { m: Mutex::new(Vec::new()), ttl }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Entry>> {
        self.m.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// open requests of `session` (for the session list's "needs permission" badge)
    pub fn waiting(&self, session: &str) -> usize {
        self.lock().iter().filter(|e| e.session == session && !matches!(e.state, State::Done(_))).count()
    }

    /// a deleted session (agent-ux item 4): every pending request of `session` in `vault` is
    /// removed — its nonce answers nothing any more — and its waiter is woken (= Deny, "gone").
    /// Returns how many were dropped.
    pub fn drop_session(&self, vault: &str, session: &str) -> usize {
        let mut v = self.lock();
        let before = v.len();
        v.retain(|e| {
            let hit = e.vault == vault && e.session == session;
            if hit {
                e.stop.fire();
            }
            !hit
        });
        before - v.len()
    }

    /// the accepted answer's entry index, or why not
    fn find(&self, v: &[Entry], window: &str, session: &str, nonce: &str, args_hash: &str) -> Result<usize, String> {
        // MUTATION-POINT (agent-perm): the nonce match. Without it an answer reaches any
        // pending request of the session.
        let i = v.iter().position(|e| ct_eq(&e.nonce, nonce)).ok_or_else(|| reject("unknown or used nonce"))?;
        let e = &v[i];
        if e.session != session {
            return Err(reject("the nonce belongs to another session"));
        }
        if e.window != window {
            return Err(reject("the answer came from another window"));
        }
        if !ct_eq(&e.args_hash, args_hash) {
            return Err(reject("args_hash does not match the pending call"));
        }
        if e.created.elapsed() >= self.ttl {
            return Err(reject("the request expired"));
        }
        match e.state {
            State::Waiting => Ok(i),
            State::Confirming => Err(reject("Always allow is being confirmed")),
            State::Done(_) => Err(reject("already answered")),
        }
    }

    /// an answer from the page. `window` = the calling window's label (from the IPC).
    pub fn answer(&self, window: &str, session: &str, nonce: &str, args_hash: &str, a: Answer) -> Result<Step, String> {
        let mut v = self.lock();
        let i = self.find(&v, window, session, nonce, args_hash)?;
        let e = &mut v[i];
        match a {
            Answer::AllowOnce | Answer::Decline => {
                e.state = State::Done(if a == Answer::AllowOnce { Decision::AllowOnce } else { Decision::Deny });
                e.stop.poke();
                Ok(Step::Done)
            }
            // a request without grants (web_search) has nothing to store: it asks every time
            Answer::AlwaysAllow if e.grants.is_empty() => Err(reject("this request has no permanent grant")),
            Answer::AlwaysAllow => {
                e.state = State::Confirming;
                Ok(Step::Confirm { vault: e.vault.clone(), tool: e.tool.clone(), target: e.target.clone(), grants: e.grants.clone() })
            }
        }
    }

    /// the native window of an Always allow closed. `stored` = Some(true) the grants were stored
    /// (AllowAlways), Some(false) Allow was pressed but storing failed (this call runs once),
    /// None = Cancel (the card stays). Err = the request is gone (stopped / expired meanwhile).
    pub fn confirmed(&self, nonce: &str, stored: Option<bool>) -> Result<(), String> {
        let mut v = self.lock();
        let e = v
            .iter_mut()
            .find(|e| ct_eq(&e.nonce, nonce) && e.state == State::Confirming)
            .ok_or_else(|| reject("no request awaits this confirmation"))?;
        e.state = match stored {
            Some(true) => State::Done(Decision::AllowAlways),
            Some(false) => State::Done(Decision::AllowOnce),
            None => State::Waiting,
        };
        e.stop.poke();
        Ok(())
    }

    /// is the request still being confirmed (the native window may store its grants)?
    pub fn confirming(&self, nonce: &str) -> bool {
        self.lock().iter().any(|e| ct_eq(&e.nonce, nonce) && e.state == State::Confirming)
    }

    /// open a request; None = the table is full (the call is declined at once)
    fn open(&self, e: Entry) -> Option<()> {
        let mut v = self.lock();
        let ttl = self.ttl;
        v.retain(|x| x.created.elapsed() < ttl + Duration::from_secs(60));
        if v.len() >= MAX_PENDING {
            return None;
        }
        v.push(e);
        Some(())
    }

    /// block until answered / stopped / expired; removes the request. Waits on the call's Stop,
    /// which an answer pokes and a cancel fires (no polling: the only timed wake is the TTL).
    fn wait(&self, nonce: &str, stop: &Stop) -> (Decision, &'static str) {
        loop {
            let left = {
                let mut v = self.lock();
                let Some(i) = v.iter().position(|e| e.nonce == nonce) else { return (Decision::Deny, "gone") };
                let e = &v[i];
                let left = self.ttl.saturating_sub(e.created.elapsed());
                let out = match e.state {
                    State::Done(d) => Some((d, if d == Decision::Deny { "declined" } else { "allowed" })),
                    // a native window still open past the TTL keeps the request until it closes
                    State::Confirming if stop.is() => Some((Decision::Deny, "stopped")),
                    State::Confirming => None,
                    State::Waiting if stop.is() => Some((Decision::Deny, "stopped")),
                    State::Waiting if left.is_zero() => Some((Decision::Deny, "expired")),
                    State::Waiting => None,
                };
                if let Some(o) = out {
                    v.remove(i);
                    return o;
                }
                if left.is_zero() { Duration::from_secs(60) } else { left }
            };
            stop.wait(left);
        }
    }
}

// ---- hashing and the card -------------------------------------------------------------

/// canonical JSON: object keys sorted, no whitespace (serde_json keeps insertion order here,
/// `preserve_order`, so the sort is explicit)
pub fn canon(v: &Value) -> String {
    fn go(v: &Value, out: &mut String) {
        match v {
            Value::Object(m) => {
                let mut ks: Vec<&String> = m.keys().collect();
                ks.sort();
                out.push('{');
                for (i, k) in ks.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String((*k).clone()).to_string());
                    out.push(':');
                    go(&m[*k], out);
                }
                out.push('}');
            }
            Value::Array(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    go(x, out);
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut s = String::new();
    go(v, &mut s);
    s
}

/// sha256(tool + "\n" + canon(args)), lowercase hex
pub fn args_hash(tool: &str, args: &Value) -> String {
    let mut h = Sha256::new();
    h.update(tool.as_bytes());
    h.update(b"\n");
    h.update(canon(args).as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max).collect();
    t.push('…');
    t
}

/// a unified-style preview of what a write call changes, from its own arguments: hunks
/// (`old_text` -> `new_text`) for note edits / proposals, the content for a new note.
/// None for calls that write nothing text-like.
pub fn diff_preview(tool: &str, args: &Value) -> Option<String> {
    let path = args.get("path").and_then(Value::as_str).unwrap_or("");
    let lines = |prefix: char, s: &str, out: &mut String| {
        for l in s.lines() {
            out.push(prefix);
            out.push(' ');
            out.push_str(l);
            out.push('\n');
        }
    };
    let mut out = String::new();
    if let Some(hs) = args.get("hunks").and_then(Value::as_array) {
        out.push_str(&format!("--- {path}\n+++ {path}\n"));
        for h in hs {
            out.push_str("@@\n");
            if let Some(o) = h.get("old_text").and_then(Value::as_str) {
                lines('-', o, &mut out);
            }
            if let Some(n) = h.get("new_text").and_then(Value::as_str) {
                lines('+', n, &mut out);
            }
        }
    } else if let Some(c) = args.get("content").and_then(Value::as_str) {
        out.push_str(&format!("+++ {path} (new)\n"));
        lines('+', c, &mut out);
    } else if let (true, Some(t)) = (matches!(tool, "note_comment" | "comment_reply" | "comment_edit"), args.get("text").and_then(Value::as_str)) {
        // #781: a comment, with the passage it is on
        let on = args.get("id").and_then(Value::as_str).unwrap_or(path);
        out.push_str(&format!("{on}\n"));
        if let Some(a) = args.get("anchor_text").and_then(Value::as_str) {
            lines('>', a, &mut out);
        }
        lines('+', t, &mut out);
    } else if tool == "note_propose_move" {
        let to = args.get("to").and_then(Value::as_str).unwrap_or("");
        out.push_str(&format!("{path} -> {to}\n"));
    } else {
        return None;
    }
    Some(clip(&out, PREVIEW_MAX))
}

/// the card event the page renders (nothing secret: the key never reaches a tool call)
fn card(nonce: &str, hash: &str, tool: &str, target: Option<&str>, args: &Value, grants: &[Grant], ttl: Duration) -> Value {
    json!({
        "kind": "perm",
        "nonce": nonce,
        "argsHash": hash,
        "tool": tool,
        "target": target,
        "preview": clip(&canon(args), PREVIEW_MAX),
        "diff": diff_preview(tool, args),
        "grants": grants.iter().map(cfg::grant_label).collect::<Vec<_>>(),
        "ttlMs": u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX),
    })
}

fn new_nonce() -> Option<String> {
    let mut b = [0u8; 16];
    crate::vaultfs::os_random(&mut b).ok()?;
    Some(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// the Ask the session's tools use: opens a pending request, emits the card to the session's
/// window, raises a "needs permission" notice (the badge for a background session), blocks.
pub fn asker(table: &'static Table, window: String, vault: String, emit: Arc<dyn Emit>, notify: Arc<dyn Notify>) -> Ask {
    Arc::new(move |a: &Asked<'_>| {
        let tool = a.denied.tool.clone();
        let hash = args_hash(&tool, a.args);
        let Some(nonce) = new_nonce() else {
            eprintln!("[agentchat] perm: no OS randomness, {tool} declined");
            return Decision::Deny;
        };
        let e = Entry {
            nonce: nonce.clone(),
            session: a.session.to_string(),
            window: window.clone(),
            vault: vault.clone(),
            tool: tool.clone(),
            target: a.denied.target.clone(),
            args_hash: hash.clone(),
            grants: a.denied.grants.clone(),
            created: Instant::now(),
            state: State::Waiting,
            stop: Arc::clone(a.stop),
        };
        if table.open(e).is_none() {
            eprintln!("[agentchat] perm: {MAX_PENDING} requests open, {tool} declined");
            return Decision::Deny;
        }
        emit.emit(a.session, card(&nonce, &hash, &tool, a.denied.target.as_deref(), a.args, &a.denied.grants, table.ttl));
        notify.notify(a.session, "Agent needs permission", &format!("The Agent asks to use {tool}."));
        let (d, how) = table.wait(&nonce, a.stop);
        emit.emit(a.session, json!({"kind": "perm_end", "nonce": nonce, "tool": tool, "outcome": how, "decision": format!("{d:?}")}));
        d
    })
}

/// the native window's text lines for an Always allow
pub fn always_lines(tool: &str, target: Option<&str>, grants: &[Grant]) -> Vec<String> {
    let mut l = vec![format!("Tool: {tool}")];
    if let Some(t) = target {
        l.push(format!("Target: {}", clip(t, 200)));
    }
    l.extend(grants.iter().map(|g| format!("Always allow: {}", cfg::grant_label(g))));
    l.push("Revocable in Settings › Agent › Permanent grants.".into());
    l
}


// ---- the answer command ---------------------------------------------------------------

const HEAD_GRANT: &str = "Always allow this for the Agent?";

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)).unwrap_or(0)
}

/// Always allow after the table accepted it: Ok(None) = Cancel, Ok(Some(true)) = stored,
/// Ok(Some(false)) = Allow pressed but storing failed. Err = refused before asking.
async fn always(win: &tauri::Window, v: &crate::Vault, nonce: &str, vault: &str, tool: &str, target: Option<&str>, grants: &[Grant]) -> Result<Option<bool>, String> {
    let (p, key) = cmds::window_vault(v)?;
    if key.id != vault {
        return Err(reject("the window's vault is not the request's vault"));
    }
    cmds::require_on(&p)?;
    let changes = grants
        .iter()
        .map(|g| cfg::validate(cfg::Change::GrantAdd { vault: vault.to_string(), grant: cfg::grant_str(g), at: now_ms() }))
        .collect::<Result<Vec<_>, String>>()?;
    if !cmds::confirm(win, HEAD_GRANT, &p, &always_lines(tool, target, grants)).await? {
        return Ok(None);
    }
    // stopped or expired while the window was open: nothing is stored
    if !table().confirming(nonce) {
        return Err(reject("the request ended while the confirmation was open"));
    }
    match cmds::write(&key, changes) {
        Ok(()) => {
            for g in grants {
                eprintln!("[agentchat] grant {vault} {}", cfg::grant_str(g));
            }
            Ok(Some(true))
        }
        Err(e) => {
            eprintln!("[agentchat] grant {vault}: not stored: {e}");
            Ok(Some(false))
        }
    }
}

/* Agent chat: the answer to an inline permission card (Allow once / Decline / Always allow).
   gate: perm::Table::answer — a pending request with this nonce (single use, TTL), of this
   session, opened for THIS calling window (win.label() from the IPC, never an argument), for
   these exact arguments (sha256 args_hash, constant-time). Always allow additionally: the
   window's vault is the request's vault + core plugin on + consent — the native confirm
   (consent::Kind::AgentChat through cmds::confirm, default Cancel) before the grant is stored
   (cfg::Change::GrantAdd) with an audit line and a toast. */
#[tauri::command]
pub(crate) async fn agentchat_perm_answer(
    win: tauri::Window,
    v: tauri::State<'_, crate::Vault>,
    session: String,
    nonce: String,
    args_hash: String,
    answer: String,
) -> Result<Value, String> {
    use tauri::Emitter;
    let a = Answer::parse(&answer).ok_or_else(|| reject("unknown answer"))?;
    let t = table();
    match t.answer(win.label(), &session, &nonce, &args_hash, a)? {
        Step::Done => Ok(json!({"ok": true, "answer": answer})),
        Step::Confirm { vault, tool, target, grants } => {
            // the request is Confirming until confirmed() runs: every path ends in it
            match always(&win, &v, &nonce, &vault, &tool, target.as_deref(), &grants).await {
                Ok(Some(stored)) => {
                    t.confirmed(&nonce, Some(stored))?;
                    let labels: Vec<String> = grants.iter().map(cfg::grant_label).collect();
                    let msg = if stored { format!("Always allowed: {}", labels.join(", ")) } else { "Allowed once (the grant could not be stored)".to_string() };
                    let _ = win.emit_to(win.label(), super::run::EVENT, json!({"kind": "toast", "session": session, "message": msg}));
                    Ok(json!({"ok": true, "answer": answer, "stored": stored}))
                }
                Ok(None) => {
                    t.confirmed(&nonce, None)?;
                    Ok(json!({"ok": true, "answer": answer, "stored": false, "cancelled": true}))
                }
                Err(e) => {
                    let _ = t.confirmed(&nonce, None);
                    Err(e)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::llm::Call;
    use super::super::run::testkit::Rec;
    use super::*;
    use opensidian_mcp_core::policy::{Mode, Refusal};
    use opensidian_mcp_core::protocol::DeniedCall;
    use std::thread;

    #[derive(Default)]
    struct N(Mutex<Vec<(String, String)>>);
    impl Notify for N {
        fn notify(&self, s: &str, t: &str, _m: &str) {
            self.0.lock().unwrap().push((s.into(), t.into()));
        }
    }

    fn leak(t: Table) -> &'static Table {
        Box::leak(Box::new(t))
    }

    fn denied(tool: &str) -> DeniedCall {
        DeniedCall {
            session: "mcp-label".into(),
            client: "Opensidian Agent".into(),
            tool: tool.into(),
            target: Some("A.md".into()),
            refusal: Refusal::NeedsMode { tool: tool.into(), needs: Mode::Edit, current: Mode::Read },
            grants: vec![Grant::Mode(Mode::Edit)],
            key: tool.into(),
        }
    }

    /// runs one refused call on a thread; returns its join handle, the recorder, the stop
    fn ask_on(
        t: &'static Table,
        session: &'static str,
        args: Value,
    ) -> (thread::JoinHandle<Decision>, Arc<Rec>, Arc<Stop>) {
        let rec = Arc::new(Rec::default());
        let stop = Arc::new(Stop::default());
        let ask = asker(t, "main".into(), "v1".into(), rec.clone(), Arc::new(N::default()));
        let (s2, r2) = (Arc::clone(&stop), Arc::clone(&rec));
        let h = thread::spawn(move || {
            let call = Call { id: "c1".into(), name: "note_edit".into(), args: args.to_string() };
            let d = denied("note_edit");
            ask(&Asked { session, call: &call, args: &args, denied: &d, stop: &s2 })
        });
        // the card is emitted before the thread blocks
        for _ in 0..200 {
            if r2.kinds().iter().any(|k| k == "perm") {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        (h, rec, stop)
    }

    fn card_of(rec: &Rec) -> (String, String) {
        let v = rec.0.lock().unwrap();
        let c = v.iter().find(|e| e["kind"] == "perm").expect("a card");
        (c["nonce"].as_str().unwrap().to_string(), c["argsHash"].as_str().unwrap().to_string())
    }

    fn args() -> Value {
        json!({"path": "A.md", "base_hash": "h", "hunks": [{"old_text": "apples", "new_text": "pears"}]})
    }

    #[test]
    fn canonical_json_sorts_keys_and_the_hash_binds_tool_and_args() {
        let a = json!({"b": 1, "a": {"z": [1, {"y": "x", "x": null}], "c": "q\""}});
        assert_eq!(canon(&a), r#"{"a":{"c":"q\"","z":[1,{"x":null,"y":"x"}]},"b":1}"#);
        let b: Value = serde_json::from_str(r#"{"a":{"z":[1,{"x":null,"y":"x"}],"c":"q\""},"b":1}"#).unwrap();
        assert_eq!(args_hash("t", &a), args_hash("t", &b), "key order does not matter");
        assert_ne!(args_hash("t", &a), args_hash("u", &a), "the tool is bound");
        assert_ne!(args_hash("t", &a), args_hash("t", &json!({"b": 2})), "the args are bound");
        assert_eq!(args_hash("t", &a).len(), 64);
        assert!(ct_eq("abc", "abc") && !ct_eq("abc", "abd") && !ct_eq("abc", "ab"));
    }

    #[test]
    fn allow_once_runs_once_and_the_nonce_is_single_use() {
        let t = leak(Table::new(TTL));
        let (h, rec, _s) = ask_on(t, "s1", args());
        let (n, hash) = card_of(&rec);
        assert_eq!(n.len(), 32, "128-bit nonce");
        assert_eq!(hash, args_hash("note_edit", &args()));
        assert_eq!(t.waiting("s1"), 1);
        assert_eq!(t.answer("main", "s1", &n, &hash, Answer::AllowOnce), Ok(Step::Done));
        assert_eq!(h.join().unwrap(), Decision::AllowOnce);
        assert!(t.answer("main", "s1", &n, &hash, Answer::AllowOnce).is_err(), "replay refused");
        assert_eq!(t.waiting("s1"), 0);
        assert!(rec.kinds().contains(&"perm_end".to_string()));
    }

    #[test]
    fn wrong_nonce_session_window_or_args_hash_is_refused_and_the_request_stays() {
        let t = leak(Table::new(TTL));
        let (h, rec, _s) = ask_on(t, "s1", args());
        let (n, hash) = card_of(&rec);
        let other = args_hash("note_edit", &json!({"path": "B.md"}));
        assert!(t.answer("main", "s1", &"0".repeat(32), &hash, Answer::AllowOnce).is_err(), "wrong nonce");
        assert!(t.answer("main", "s2", &n, &hash, Answer::AllowOnce).is_err(), "another session");
        assert!(t.answer("other-window", "s1", &n, &hash, Answer::AllowOnce).is_err(), "another window");
        assert!(t.answer("main", "s1", &n, &other, Answer::AllowOnce).is_err(), "other args");
        assert_eq!(t.waiting("s1"), 1, "still pending after refused answers");
        assert_eq!(t.answer("main", "s1", &n, &hash, Answer::Decline), Ok(Step::Done));
        assert_eq!(h.join().unwrap(), Decision::Deny);
    }

    #[test]
    fn a_wrong_nonce_never_answers_another_pending_call_of_the_session() {
        let t = leak(Table::new(TTL));
        let (h1, r1, s1) = ask_on(t, "s1", args());
        let (h2, r2, s2) = ask_on(t, "s1", args());
        let (n1, hash) = card_of(&r1);
        let (n2, _) = card_of(&r2);
        assert_ne!(n1, n2);
        assert!(t.answer("main", "s1", "deadbeef", &hash, Answer::AllowOnce).is_err());
        assert_eq!(t.waiting("s1"), 2);
        s1.fire();
        s2.fire();
        assert_eq!(h1.join().unwrap(), Decision::Deny);
        assert_eq!(h2.join().unwrap(), Decision::Deny);
    }

    /// agent-ux item 4: deleting a session drops its pending nonces (they answer nothing) and
    /// wakes the blocked call as a Deny; another session's request stays
    #[test]
    fn a_deleted_sessions_pending_nonces_are_dropped() {
        let t = leak(Table::new(TTL));
        let (h1, r1, _s1) = ask_on(t, "agent/del.md", args());
        let (h2, r2, s2) = ask_on(t, "agent/keep.md", args());
        let (n1, hash1) = card_of(&r1);
        let (n2, hash2) = card_of(&r2);
        assert_eq!(t.drop_session("other-vault", "agent/del.md"), 0, "another vault's session is not this one");
        assert_eq!(t.drop_session("v1", "agent/del.md"), 1);
        assert_eq!(h1.join().unwrap(), Decision::Deny, "the blocked call is woken and declined");
        assert_eq!(t.waiting("agent/del.md"), 0);
        assert!(t.answer("main", "agent/del.md", &n1, &hash1, Answer::AllowOnce).is_err(), "a dropped nonce answers nothing");
        assert_eq!(t.waiting("agent/keep.md"), 1, "the other session's request stays");
        assert_eq!(t.answer("main", "agent/keep.md", &n2, &hash2, Answer::Decline), Ok(Step::Done));
        assert_eq!(h2.join().unwrap(), Decision::Deny);
        drop(s2);
    }

    #[test]
    fn the_ttl_declines_and_removes_the_request() {
        let t = leak(Table::new(Duration::from_millis(150)));
        let (h, rec, _s) = ask_on(t, "s1", args());
        let (n, hash) = card_of(&rec);
        let t0 = Instant::now();
        assert_eq!(h.join().unwrap(), Decision::Deny);
        assert!(t0.elapsed() < Duration::from_secs(5));
        assert!(t.answer("main", "s1", &n, &hash, Answer::AllowOnce).is_err(), "expired");
        let v = rec.0.lock().unwrap();
        assert_eq!(v.iter().find(|e| e["kind"] == "perm_end").unwrap()["outcome"], "expired");
    }

    #[test]
    fn stop_ends_a_pending_request_at_once() {
        let t = leak(Table::new(TTL));
        let (h, _rec, stop) = ask_on(t, "s1", args());
        let t0 = Instant::now();
        stop.fire();
        assert_eq!(h.join().unwrap(), Decision::Deny);
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert_eq!(t.waiting("s1"), 0);
    }

    #[test]
    fn always_allow_needs_the_confirmation_and_cancel_keeps_the_card() {
        let t = leak(Table::new(TTL));
        let (h, rec, _s) = ask_on(t, "s1", args());
        let (n, hash) = card_of(&rec);
        match t.answer("main", "s1", &n, &hash, Answer::AlwaysAllow).unwrap() {
            Step::Confirm { vault, tool, grants, .. } => {
                assert_eq!((vault.as_str(), tool.as_str()), ("v1", "note_edit"));
                assert_eq!(grants, vec![Grant::Mode(Mode::Edit)]);
            }
            s => panic!("{s:?}"),
        }
        assert!(t.confirming(&n));
        assert!(t.answer("main", "s1", &n, &hash, Answer::AllowOnce).is_err(), "no answer while confirming");
        t.confirmed(&n, None).unwrap();
        assert!(!t.confirming(&n), "Cancel: back to the card");
        assert!(matches!(t.answer("main", "s1", &n, &hash, Answer::AlwaysAllow), Ok(Step::Confirm { .. })));
        t.confirmed(&n, Some(true)).unwrap();
        assert_eq!(h.join().unwrap(), Decision::AllowAlways);
        assert!(t.confirmed(&n, Some(true)).is_err(), "nothing left to confirm");
    }

    /// #731: a request without grants (web_search) cannot be answered with Always allow
    #[test]
    fn always_allow_is_refused_when_there_is_nothing_to_grant() {
        let t = leak(Table::new(TTL));
        let (h, rec, _s) = ask_on(t, "s1", args());
        let (n, hash) = card_of(&rec);
        t.lock()[0].grants.clear();
        assert!(t.answer("main", "s1", &n, &hash, Answer::AlwaysAllow).is_err());
        assert!(!t.confirming(&n));
        assert_eq!(t.waiting("s1"), 1, "the card stays");
        assert_eq!(t.answer("main", "s1", &n, &hash, Answer::AllowOnce), Ok(Step::Done));
        assert_eq!(h.join().unwrap(), Decision::AllowOnce);
    }

    #[test]
    fn a_failed_store_still_runs_the_call_once() {
        let t = leak(Table::new(TTL));
        let (h, rec, _s) = ask_on(t, "s1", args());
        let (n, hash) = card_of(&rec);
        t.answer("main", "s1", &n, &hash, Answer::AlwaysAllow).unwrap();
        t.confirmed(&n, Some(false)).unwrap();
        assert_eq!(h.join().unwrap(), Decision::AllowOnce);
    }

    #[test]
    fn the_card_carries_preview_diff_and_grant_labels_but_no_key() {
        let t = leak(Table::new(TTL));
        let (_h, rec, s) = ask_on(t, "s1", args());
        {
            let v = rec.0.lock().unwrap();
            let c = v.iter().find(|e| e["kind"] == "perm").unwrap();
            assert_eq!(c["tool"], "note_edit");
            assert_eq!(c["target"], "A.md");
            assert_eq!(c["session"], "s1");
            let d = c["diff"].as_str().unwrap();
            assert!(d.contains("- apples") && d.contains("+ pears"), "{d}");
            assert_eq!(c["grants"][0], cfg::grant_label(&Grant::Mode(Mode::Edit)));
            assert!(!c.to_string().contains("sk-"));
        }
        s.fire();
    }

    #[test]
    fn diff_preview_covers_create_move_and_is_bounded() {
        let c = diff_preview("note_create", &json!({"path": "N.md", "content": "a\nb"})).unwrap();
        assert!(c.contains("+++ N.md (new)\n+ a\n+ b\n"), "{c}");
        let c = diff_preview("note_comment", &json!({"path": "A.md", "anchor_text": "apples", "text": "ripe?"})).unwrap();
        assert_eq!(c, "A.md\n> apples\n+ ripe?\n");
        let c = diff_preview("comment_reply", &json!({"id": "c-k7m2qx9d", "text": "yes"})).unwrap();
        assert_eq!(c, "c-k7m2qx9d\n+ yes\n");
        let m = diff_preview("note_propose_move", &json!({"path": "A.md", "to": "B.md"})).unwrap();
        assert_eq!(m, "A.md -> B.md\n");
        assert_eq!(diff_preview("command_run", &json!({"id": "x"})), None);
        let big = diff_preview("note_create", &json!({"path": "N.md", "content": "x".repeat(10_000)})).unwrap();
        assert!(big.chars().count() <= PREVIEW_MAX + 1);
    }

    #[test]
    fn answers_parse_only_the_three_buttons() {
        assert_eq!(Answer::parse("allow_once"), Some(Answer::AllowOnce));
        assert_eq!(Answer::parse("decline"), Some(Answer::Decline));
        assert_eq!(Answer::parse("always_allow"), Some(Answer::AlwaysAllow));
        assert_eq!(Answer::parse("allow"), None);
    }

    #[test]
    fn the_answer_command_states_its_gate_and_is_registered() {
        let all = include_str!("perm.rs");
        let src = &all[..all.find("#[cfg(test)]").unwrap()];
        let at = src.find("#[tauri::command]").unwrap();
        assert_eq!(src.matches("#[tauri::command]").count(), 1);
        let comment = &src[src[..at].rfind("/*").unwrap()..at];
        assert!(comment.contains("gate:"));
        let body = &src[at..];
        assert!(body.contains("t.answer(win.label(),"), "the window comes from the IPC, never from the page");
        assert!(!body.contains("window: String"), "no page-supplied window");
        assert!(src.contains("cmds::confirm(win, HEAD_GRANT"), "Always allow needs the native confirm");
        assert!(src.contains("eprintln!(\"[agentchat] grant {vault}"), "audit line");
        let confirm = src.find("cmds::confirm(win, HEAD_GRANT").unwrap();
        assert!(src.find("cmds::write(&key, changes)").unwrap() > confirm, "stored only after the confirm");
        let main = include_str!("../main.rs");
        assert!(main[main.find("generate_handler![").unwrap()..].contains("agentchat::perm::agentchat_perm_answer"));
    }
}
