// SPDX-License-Identifier: GPL-3.0-or-later
/*! agent-core: the agent loop (design §2.1). One thread per running session, at most one run per
session (`Runs`), in Rust — the webview only sends the user's message and renders events.

A run: call the model (llm::complete: streaming, retries) → text deltas go out at once as
`delta` events → when the answer asks for tools, run every call IN ORDER through `Tools`
(policy, inline permission and snapshots live behind that seam, items 4-5), append the
assistant message and one `role: "tool"` message per call, call the model again — until it
answers without tools, the step cap (MAX_STEPS model calls per user message) is reached, the
user cancels, or an error ends it. The history stays well-formed in every ending: every
assistant `tool_calls` entry gets its `tool` answer (a cancelled one says so).

Events ("agentchat:ev", emitted to the session's window only, payload.session = the session):
  {kind:"start"}                         a run began
  {kind:"step", n}                       model call n (1-based)
  {kind:"delta", text}                   streamed assistant text
  {kind:"retry", n, why}                 retrying after 429 / 5xx / a failed connection
  {kind:"assistant", message}            the finished assistant message (with tool_calls)
  {kind:"tool_call", id, name, args}     a call is about to run
  {kind:"tool_result", id, name, content, error}   its result (content truncated for the UI)
  {kind:"end", end, error?}              end ∈ done | cancelled | max_steps | error | no_tools
`Emit` receives them all; the session-file writer (md.rs) sits behind the same seam.
*/
use super::keys::Key;
use super::llm::{self, Call, Fail};
use super::net::{Cancel, Transport};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// model calls per user message
pub const MAX_STEPS: u32 = 24;
/// a tool result as the model sees it
pub const RESULT_MAX: usize = 64 * 1024;
/// a tool result as the UI event carries it
pub const RESULT_EVENT_MAX: usize = 8 * 1024;
pub const EVENT: &str = "agentchat:ev";

/// where events go
pub trait Emit: Send + Sync {
    fn emit(&self, session: &str, ev: Value);
}

/// the result of one tool call
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOut {
    pub content: String,
    pub is_error: bool,
}

impl ToolOut {
    pub fn ok(s: impl Into<String>) -> ToolOut {
        ToolOut { content: s.into(), is_error: false }
    }
    pub fn err(s: impl Into<String>) -> ToolOut {
        ToolOut { content: s.into(), is_error: true }
    }
}

/// the tool executor of a run (tools.rs: mcp-core + notify_user + inline permission)
pub trait Tools: Send + Sync {
    /// OpenAI function tools offered to the model
    fn defs(&self) -> Vec<Value>;
    /// run one call; may block (an inline permission waits for the user) and must return
    /// promptly once `cancel` is set
    fn call(&self, session: &str, call: &Call, cancel: &Cancel) -> ToolOut;
}

/// what one run needs; built by the command from config + keyring + session file
pub struct Job {
    pub session: String,
    /// {base}/chat/completions
    pub url: String,
    pub key: Option<Key>,
    /// the endpoint's model id
    pub model: String,
    /// system prompt + history + the new user message
    pub messages: Vec<Value>,
    pub max_steps: u32,
}

/// the endpoint URL of a base as cfg::norm_base stores it
pub fn completions_url(base: &str) -> String {
    format!("{}/chat/completions", base.trim_end_matches('/'))
}

#[derive(Debug, Clone, PartialEq)]
pub enum End {
    Done,
    Cancelled,
    MaxSteps,
    Error(String),
    NoTools(String),
}

impl End {
    pub fn name(&self) -> &'static str {
        match self {
            End::Done => "done",
            End::Cancelled => "cancelled",
            End::MaxSteps => "max_steps",
            End::Error(_) => "error",
            End::NoTools(_) => "no_tools",
        }
    }
}

/// how a run ended and the messages it appended to the history
#[derive(Debug)]
pub struct Outcome {
    pub end: End,
    pub added: Vec<Value>,
}

/// cut text to at most `max` bytes on a char boundary, saying so
pub fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut i = max;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    format!("{}\n…[truncated {} bytes]", &s[..i], s.len() - i)
}

fn tool_msg(id: &str, content: &str) -> Value {
    json!({"role": "tool", "tool_call_id": id, "content": content})
}

/// one run, on the calling thread
pub fn run(job: &Job, net: &dyn Transport, tools: &dyn Tools, emit: &dyn Emit, cancel: &Cancel, wait: &dyn Fn(Duration, &Cancel) -> bool) -> Outcome {
    let s = job.session.as_str();
    let defs = tools.defs();
    let mut msgs = job.messages.clone();
    let mut added = Vec::new();
    let t0 = std::time::Instant::now();
    // agent-ux item 8: the indicator's token count = streamed content chunks of this run (an
    // OpenAI-style stream sends about one token per chunk; no endpoint is asked for usage)
    let mut tokens: u64 = 0;
    emit.emit(s, json!({"kind": "start", "model": job.model}));
    let end = 'run: {
        for step in 1..=job.max_steps.max(1) {
            if cancel.is() {
                break 'run End::Cancelled;
            }
            emit.emit(s, json!({"kind": "step", "n": step}));
            let body = llm::body(&job.model, &msgs, &defs);
            let mut partial = String::new();
            let r = llm::complete(
                net,
                &job.url,
                job.key.as_ref(),
                &job.model,
                body,
                !defs.is_empty(),
                cancel,
                &mut |d: &str| {
                    partial.push_str(d);
                    tokens += 1;
                    emit.emit(s, json!({"kind": "delta", "text": d, "tokens": tokens}));
                },
                &mut |n: u32, why: &str| emit.emit(s, json!({"kind": "retry", "n": n, "why": why})),
                wait,
            );
            let turn = match r {
                Ok(t) => t,
                Err(f) => {
                    if !partial.is_empty() {
                        let m = json!({"role": "assistant", "content": partial});
                        emit.emit(s, json!({"kind": "assistant", "message": m}));
                        added.push(m);
                    }
                    break 'run match f {
                        Fail::Cancelled => End::Cancelled,
                        Fail::NoTools(e) => End::NoTools(e),
                        Fail::Fatal(e) | Fail::Retry(_, e) => End::Error(e),
                    };
                }
            };
            let m = turn.message();
            emit.emit(s, json!({"kind": "assistant", "message": m}));
            msgs.push(m.clone());
            added.push(m);
            if !turn.wants_tools() {
                break 'run End::Done;
            }
            let calls = turn.calls();
            let mut cancelled = false;
            // agent-ux item 7: the calls of one model turn carry the turn (step), their place and
            // count, so the page groups them; each result carries the call's run time
            for (i, c) in calls.iter().enumerate() {
                let out = if cancelled || cancel.is() {
                    cancelled = true;
                    ToolOut::err("cancelled by the user before it ran")
                } else {
                    emit.emit(s, json!({"kind": "tool_call", "id": c.id, "name": c.name, "args": clip(&c.args, RESULT_EVENT_MAX), "step": step, "n": i + 1, "of": calls.len()}));
                    let tc = std::time::Instant::now();
                    let o = tools.call(s, c, cancel);
                    emit.emit(s, json!({"kind": "tool_result", "id": c.id, "name": c.name, "content": clip(&o.content, RESULT_EVENT_MAX), "error": o.is_error, "step": step, "ms": tc.elapsed().as_millis() as u64}));
                    o
                };
                let content = if out.is_error { format!("ERROR: {}", out.content) } else { out.content };
                let tm = tool_msg(&c.id, &clip(&content, RESULT_MAX));
                msgs.push(tm.clone());
                added.push(tm);
            }
            if cancelled || cancel.is() {
                break 'run End::Cancelled;
            }
        }
        End::MaxSteps
    };
    let mut ev = json!({"kind": "end", "end": end.name(), "tokens": tokens, "ms": t0.elapsed().as_millis() as u64});
    match &end {
        End::Error(e) | End::NoTools(e) => ev["error"] = json!(super::net::redact(e, job.key.as_ref())),
        End::MaxSteps => ev["error"] = json!(format!("stopped after {} model calls (the step limit)", job.max_steps)),
        _ => {}
    }
    emit.emit(s, ev);
    Outcome { end, added }
}

/// the running sessions: one run per session, cancellable from any thread
#[derive(Default)]
pub struct Runs {
    m: Mutex<HashMap<String, Arc<Cancel>>>,
}

impl Runs {
    pub fn new() -> Runs {
        Runs::default()
    }
    /// claim the session; refused while a run of it is going
    pub fn begin(&self, session: &str) -> Result<Arc<Cancel>, String> {
        let mut m = self.m.lock().unwrap_or_else(|e| e.into_inner());
        if m.contains_key(session) {
            return Err("agent: this session is already running; stop it first".into());
        }
        let c = Arc::new(Cancel::new());
        m.insert(session.to_string(), c.clone());
        Ok(c)
    }
    pub fn end(&self, session: &str) {
        self.m.lock().unwrap_or_else(|e| e.into_inner()).remove(session);
    }
    /// stop a run; false when none is going
    pub fn cancel(&self, session: &str) -> bool {
        let c = self.m.lock().unwrap_or_else(|e| e.into_inner()).get(session).cloned();
        match c {
            Some(c) => {
                c.cancel();
                true
            }
            None => false,
        }
    }
    pub fn running(&self) -> Vec<String> {
        let mut v: Vec<String> = self.m.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect();
        v.sort();
        v
    }
    pub fn cancel_all(&self) {
        let all: Vec<Arc<Cancel>> = self.m.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        for c in all {
            c.cancel();
        }
    }
}

/// start a run on its own thread; `done` gets the outcome after the session is released
pub fn spawn(
    runs: Arc<Runs>,
    job: Job,
    net: Arc<dyn Transport>,
    tools: Arc<dyn Tools>,
    emit: Arc<dyn Emit>,
    done: Box<dyn FnOnce(Outcome) + Send>,
) -> Result<(), String> {
    let cancel = runs.begin(&job.session)?;
    let r = std::thread::Builder::new().name(format!("agentchat-{}", job.session)).spawn(move || {
        let out = run(&job, net.as_ref(), tools.as_ref(), emit.as_ref(), &cancel, &llm::sleep);
        runs.end(&job.session);
        done(out);
    });
    r.map(|_| ()).map_err(|e| format!("agent: cannot start the run: {e}"))
}

/// events to the session's own window (the label of the window that started the run)
pub struct WinEmit {
    pub app: tauri::AppHandle,
    pub label: String,
}

impl Emit for WinEmit {
    fn emit(&self, session: &str, mut ev: Value) {
        use tauri::Emitter;
        ev["session"] = json!(session);
        let _ = self.app.emit_to(self.label.as_str(), EVENT, ev);
    }
}

#[cfg(test)]
pub mod testkit {
    use super::*;

    /// records every event
    #[derive(Default)]
    pub struct Rec(pub Mutex<Vec<Value>>);
    impl Emit for Rec {
        fn emit(&self, session: &str, mut ev: Value) {
            ev["session"] = json!(session);
            self.0.lock().unwrap().push(ev);
        }
    }
    impl Rec {
        pub fn kinds(&self) -> Vec<String> {
            self.0.lock().unwrap().iter().map(|e| e["kind"].as_str().unwrap_or("").to_string()).collect()
        }
    }

    /// tools that answer from a function and record calls
    pub struct FnTools<F: Fn(&Call) -> ToolOut + Send + Sync>(pub F, pub Mutex<Vec<Call>>);
    impl<F: Fn(&Call) -> ToolOut + Send + Sync> Tools for FnTools<F> {
        fn defs(&self) -> Vec<Value> {
            vec![json!({"type":"function","function":{"name":"note_read","description":"","parameters":{"type":"object"}}})]
        }
        fn call(&self, _s: &str, c: &Call, _cancel: &Cancel) -> ToolOut {
            self.1.lock().unwrap().push(c.clone());
            (self.0)(c)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::llm::sse_fixture as fx;
    use super::super::net::fake::{Answer, Fake};
    use super::testkit::*;
    use super::*;

    fn job(msgs: Vec<Value>) -> Job {
        Job { session: "s1".into(), url: completions_url("http://127.0.0.1:9/v1/"), key: Some(Key::for_test("sk-test-RUNKEY")), model: "m1".into(), messages: msgs, max_steps: MAX_STEPS }
    }
    fn nowait(_: Duration, c: &Cancel) -> bool {
        !c.is()
    }
    fn user(t: &str) -> Vec<Value> {
        vec![json!({"role":"system","content":"sys"}), json!({"role":"user","content":t})]
    }

    #[test]
    fn agentchat_run_text_only_streams_and_ends_done() {
        let f = Fake::new(vec![Answer::Ok(vec![fx::text(&["Hi", " there"])])]);
        let tools = FnTools(|_| ToolOut::ok("x"), Mutex::new(vec![]));
        let rec = Rec::default();
        let out = run(&job(user("hello")), &f, &tools, &rec, &Cancel::new(), &nowait);
        assert_eq!(out.end, End::Done);
        assert_eq!(out.added, vec![json!({"role":"assistant","content":"Hi there"})]);
        assert_eq!(rec.kinds(), vec!["start", "step", "delta", "delta", "assistant", "end"]);
        assert_eq!(f.seen.lock().unwrap()[0].0, "http://127.0.0.1:9/v1/chat/completions");
        let b = &f.bodies()[0];
        assert_eq!(b["stream"], true);
        assert_eq!(b["tools"][0]["function"]["name"], "note_read");
        assert!(rec.0.lock().unwrap().iter().all(|e| e["session"] == "s1"));
    }

    #[test]
    fn agentchat_run_tool_round_trip_parallel_calls_in_order() {
        let f = Fake::new(vec![
            Answer::Ok(vec![fx::calls(&[(0, "c1", "note_read", &["{\"path\":\"a.md\"}"][..]), (1, "c2", "note_read", &["{\"path\":\"b.md\"}"][..])])]),
            Answer::Ok(vec![fx::text(&["done"])]),
        ]);
        let tools = FnTools(|c: &Call| if c.args.contains("b.md") { ToolOut::err("refused: not allowed") } else { ToolOut::ok("# A") }, Mutex::new(vec![]));
        let rec = Rec::default();
        let out = run(&job(user("read")), &f, &tools, &rec, &Cancel::new(), &nowait);
        assert_eq!(out.end, End::Done);
        let called: Vec<String> = tools.1.lock().unwrap().iter().map(|c| c.id.clone()).collect();
        assert_eq!(called, vec!["c1", "c2"]);
        // the second request carries assistant tool_calls + both tool answers, in order
        let b = &f.bodies()[1];
        let m = b["messages"].as_array().unwrap();
        assert_eq!(m[2]["tool_calls"][0]["id"], "c1");
        assert_eq!(m[3], json!({"role":"tool","tool_call_id":"c1","content":"# A"}));
        assert_eq!(m[4]["tool_call_id"], "c2");
        assert!(m[4]["content"].as_str().unwrap().starts_with("ERROR: refused"), "a refusal goes back as a tool error");
        assert_eq!(out.added.len(), 4);
        let k = rec.kinds();
        assert!(k.contains(&"tool_call".to_string()) && k.contains(&"tool_result".to_string()));
    }

    /* agent-ux item 7: every tool call of one model turn names its turn, place and count (the page's
       "Using N tools" group), every result its turn and run time; a later turn is a later step. */
    #[test]
    fn tool_calls_carry_their_turn_place_and_run_time() {
        let f = Fake::new(vec![
            Answer::Ok(vec![fx::calls(&[(0, "c1", "note_read", &["{\"path\":\"a.md\"}"][..]), (1, "c2", "note_read", &["{\"path\":\"b.md\"}"][..])])]),
            Answer::Ok(vec![fx::calls(&[(0, "c3", "note_read", &["{\"path\":\"c.md\"}"][..])])]),
            Answer::Ok(vec![fx::text(&["done"])]),
        ]);
        let tools = FnTools(|_| ToolOut::ok("# A"), Mutex::new(vec![]));
        let rec = Rec::default();
        run(&job(user("read")), &f, &tools, &rec, &Cancel::new(), &nowait);
        let ev = rec.0.lock().unwrap().clone();
        let calls: Vec<(String, u64, u64, u64)> = ev.iter().filter(|e| e["kind"] == "tool_call").map(|e| (e["id"].as_str().unwrap().to_string(), e["step"].as_u64().unwrap(), e["n"].as_u64().unwrap(), e["of"].as_u64().unwrap())).collect();
        assert_eq!(calls, vec![("c1".into(), 1, 1, 2), ("c2".into(), 1, 2, 2), ("c3".into(), 2, 1, 1)]);
        let res: Vec<(String, u64, bool)> = ev.iter().filter(|e| e["kind"] == "tool_result").map(|e| (e["id"].as_str().unwrap().to_string(), e["step"].as_u64().unwrap(), e["ms"].is_u64())).collect();
        assert_eq!(res, vec![("c1".into(), 1, true), ("c2".into(), 1, true), ("c3".into(), 2, true)]);
    }

    /* agent-ux item 8: the streaming indicator's count — every delta carries the run's running token
       (chunk) count, the end event the total and the run's wall time. */
    #[test]
    fn deltas_count_streamed_tokens_and_the_end_carries_total_and_time() {
        let f = Fake::new(vec![Answer::Ok(vec![fx::text(&["Hi", " there", "!"])])]);
        let tools = FnTools(|_| ToolOut::ok("x"), Mutex::new(vec![]));
        let rec = Rec::default();
        run(&job(user("hello")), &f, &tools, &rec, &Cancel::new(), &nowait);
        let ev = rec.0.lock().unwrap().clone();
        let n: Vec<u64> = ev.iter().filter(|e| e["kind"] == "delta").map(|e| e["tokens"].as_u64().unwrap()).collect();
        assert_eq!(n, vec![1, 2, 3]);
        let end = ev.last().unwrap();
        assert_eq!((end["kind"].as_str(), end["tokens"].as_u64()), (Some("end"), Some(3)));
        assert!(end["ms"].is_u64());
    }

    #[test]
    fn agentchat_run_stops_at_max_steps() {
        let script = (0..3).map(|i| Answer::Ok(vec![fx::calls(&[(0, ["a", "b", "c"][i], "note_read", &["{}"][..])])])).collect();
        let f = Fake::new(script);
        let tools = FnTools(|_| ToolOut::ok("r"), Mutex::new(vec![]));
        let rec = Rec::default();
        let mut j = job(user("loop"));
        j.max_steps = 3;
        let out = run(&j, &f, &tools, &rec, &Cancel::new(), &nowait);
        assert_eq!(out.end, End::MaxSteps);
        assert_eq!(f.seen.lock().unwrap().len(), 3);
        let last = rec.0.lock().unwrap().last().cloned().unwrap();
        assert_eq!(last["end"], "max_steps");
    }

    #[test]
    fn agentchat_run_cancel_mid_tools_answers_every_call() {
        let f = Fake::new(vec![Answer::Ok(vec![fx::calls(&[(0, "c1", "note_read", &["{}"][..]), (1, "c2", "note_read", &["{}"][..])])])]);
        let c = Arc::new(Cancel::new());
        let c2 = c.clone();
        let tools = FnTools(
            move |_| {
                c2.cancel();
                ToolOut::ok("r1")
            },
            Mutex::new(vec![]),
        );
        let rec = Rec::default();
        let out = run(&job(user("x")), &f, &tools, &rec, &c, &nowait);
        assert_eq!(out.end, End::Cancelled);
        assert_eq!(tools.1.lock().unwrap().len(), 1, "the second call never ran");
        assert_eq!(out.added.len(), 3);
        assert!(out.added[2]["content"].as_str().unwrap().contains("cancelled"));
    }

    #[test]
    fn agentchat_run_error_and_no_tools_end_with_a_redacted_card() {
        let f = Fake::new(vec![Answer::Status(400, None, r#"{"error":{"message":"tools are not supported"}}"#)]);
        let tools = FnTools(|_| ToolOut::ok("r"), Mutex::new(vec![]));
        let rec = Rec::default();
        let out = run(&job(user("x")), &f, &tools, &rec, &Cancel::new(), &nowait);
        assert!(matches!(out.end, End::NoTools(ref e) if e.contains("m1")));
        let f = Fake::new(vec![Answer::Status(403, None, "denied for sk-test-RUNKEY")]);
        let rec = Rec::default();
        let out = run(&job(user("x")), &f, &tools, &rec, &Cancel::new(), &nowait);
        assert!(matches!(out.end, End::Error(_)));
        let all = serde_json::to_string(&*rec.0.lock().unwrap()).unwrap();
        assert!(!all.contains("RUNKEY") && !all.contains("sk-"), "{all}");
    }

    #[test]
    fn agentchat_runs_one_per_session_and_cancel_by_session() {
        let r = Runs::new();
        let c = r.begin("a").unwrap();
        assert!(r.begin("a").is_err());
        assert!(r.begin("b").is_ok());
        assert!(r.cancel("a"));
        assert!(c.is());
        assert!(!r.cancel("zzz"));
        r.end("a");
        assert_eq!(r.running(), vec!["b"]);
        assert!(r.begin("a").is_ok());
    }

    #[test]
    fn agentchat_spawn_runs_in_background_and_releases_the_session() {
        let runs = Arc::new(Runs::new());
        let f: Arc<dyn Transport> = Arc::new(Fake::new(vec![Answer::Ok(vec![fx::text(&["bg"])])]));
        let tools: Arc<dyn Tools> = Arc::new(FnTools(|_| ToolOut::ok("r"), Mutex::new(vec![])));
        let rec = Arc::new(Rec::default());
        let (tx, rx) = std::sync::mpsc::channel();
        spawn(runs.clone(), job(user("x")), f, tools, rec.clone(), Box::new(move |o| tx.send(o.end).unwrap())).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), End::Done);
        assert!(runs.running().is_empty());
        assert!(rec.kinds().contains(&"delta".to_string()));
    }

    #[test]
    fn agentchat_clip_keeps_char_boundaries() {
        assert_eq!(clip("abc", 5), "abc");
        let c = clip("ééé", 3);
        assert!(c.starts_with("é\n…[truncated"), "{c}");
    }
}
