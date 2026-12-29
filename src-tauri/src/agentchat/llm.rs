// SPDX-License-Identifier: GPL-3.0-or-later
/*! agent-core: the OpenAI-compatible chat-completions protocol (design §2.1 steps 2-3, 7).

- `body`: the request — model, messages, tools (OpenAI function schemas made from mcp-core tool
  definitions by `fn_schema`), tool_choice "auto", stream true.
- `Sse`: the `text/event-stream` reader — `data:` lines (several joined by "\n"), comments and
  other fields ignored, CRLF or LF, `[DONE]`; a line over LINE_MAX is an error, not a buffer.
- `Turn`: one streamed assistant answer — text deltas, reasoning ignored, `tool_calls[i]` deltas
  assembled by `index` (id and name once, `arguments` concatenated: parallel calls work),
  finish_reason, an in-stream `error` object.
- `classify`: a failed request — 429 / 5xx retry (1 s, 2 s, 4 s, Retry-After honoured up to
  30 s), a 4xx naming tools or functions is "model <id> does not support tool calling" (there is
  NO retry without tools), any other 4xx is an error card with the status and message.
- `complete`: one model call with those retries; text deltas go to `on_text` as they arrive.
*/
use super::keys::Key;
use super::net::{Cancel, NetErr, Req, Transport};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::time::Duration;

/// one SSE line (a provider streams small JSON chunks; a 1 MiB line is broken or hostile)
pub const LINE_MAX: usize = 1024 * 1024;
/// one assembled tool call's arguments
pub const ARGS_MAX: usize = 4 * 1024 * 1024;
/// parallel tool calls in one answer
pub const CALLS_MAX: usize = 64;
/// retries of one model call after the first attempt (429 / 5xx / a connection that failed
/// before any byte arrived)
pub const RETRIES: u32 = 3;
pub const RETRY_AFTER_MAX: u64 = 30;

/// an mcp-core tool definition ({name, description, inputSchema}) as an OpenAI function tool
pub fn fn_schema(def: &Value) -> Option<Value> {
    let name = def.get("name")?.as_str()?;
    let mut params = def.get("inputSchema").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}}));
    if params.get("type").is_none() {
        params["type"] = json!("object");
    }
    Some(json!({
        "type": "function",
        "function": {
            "name": name,
            "description": def.get("description").and_then(Value::as_str).unwrap_or(""),
            "parameters": params,
        }
    }))
}

/// the request body of one model call
pub fn body(model: &str, messages: &[Value], tools: &[Value]) -> Vec<u8> {
    let mut b = Map::new();
    b.insert("model".into(), json!(model));
    b.insert("messages".into(), Value::Array(messages.to_vec()));
    if !tools.is_empty() {
        b.insert("tools".into(), Value::Array(tools.to_vec()));
        b.insert("tool_choice".into(), json!("auto"));
    }
    b.insert("stream".into(), json!(true));
    serde_json::to_vec(&Value::Object(b)).unwrap_or_default()
}

/// one SSE event the reader produced
#[derive(Debug, PartialEq)]
pub enum Ev {
    Data(String),
    Done,
}

/// the incremental `text/event-stream` reader
#[derive(Default)]
pub struct Sse {
    line: Vec<u8>,
    data: Vec<String>,
    /// a CR ended the last chunk: a LF at the start of the next one belongs to it
    cr: bool,
    done: bool,
}

impl Sse {
    pub fn new() -> Sse {
        Sse::default()
    }
    pub fn done(&self) -> bool {
        self.done
    }
    /// feed bytes; complete events come out in order
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Ev>, String> {
        let mut out = Vec::new();
        for &b in bytes {
            if self.done {
                break;
            }
            if self.cr && b == b'\n' {
                self.cr = false;
                continue;
            }
            self.cr = b == b'\r';
            if b == b'\n' || b == b'\r' {
                let line = std::mem::take(&mut self.line);
                self.line_end(&line, &mut out);
                continue;
            }
            if self.line.len() >= LINE_MAX {
                return Err(format!("Agent: the endpoint sent a stream line over {} KiB", LINE_MAX >> 10));
            }
            self.line.push(b);
        }
        Ok(out)
    }
    /// the stream closed: a last event without its blank line still counts
    pub fn finish(&mut self) -> Vec<Ev> {
        let mut out = Vec::new();
        if !self.line.is_empty() {
            let line = std::mem::take(&mut self.line);
            self.line_end(&line, &mut out);
        }
        if !self.done {
            self.dispatch(&mut out);
        }
        out
    }
    fn line_end(&mut self, line: &[u8], out: &mut Vec<Ev>) {
        if line.is_empty() {
            self.dispatch(out);
            return;
        }
        if line[0] == b':' {
            return; // comment / keep-alive
        }
        let s = String::from_utf8_lossy(line);
        let (field, value) = match s.split_once(':') {
            Some((f, v)) => (f.to_string(), v.strip_prefix(' ').unwrap_or(v).to_string()),
            None => (s.to_string(), String::new()),
        };
        if field == "data" {
            // a provider that never sends the blank line between events: one `data:` line
            // holding a whole JSON value or [DONE] is dispatched at once
            let v = value.trim();
            if self.data.is_empty() && (v == "[DONE]" || serde_json::from_str::<Value>(v).is_ok()) {
                self.data.push(value);
                self.dispatch(out);
            } else {
                self.data.push(value);
            }
        }
    }
    fn dispatch(&mut self, out: &mut Vec<Ev>) {
        if self.data.is_empty() {
            return;
        }
        let d = std::mem::take(&mut self.data).join("\n");
        if d.trim() == "[DONE]" {
            self.done = true;
            out.push(Ev::Done);
        } else {
            out.push(Ev::Data(d));
        }
    }
}

/// one tool call as the model asked for it
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub args: String,
}

/// one streamed assistant answer
#[derive(Debug, Default)]
pub struct Turn {
    pub text: String,
    pub calls: BTreeMap<u64, Call>,
    pub finish: Option<String>,
    pub error: Option<String>,
}

impl Turn {
    /// apply one chunk; returns the text delta (if any) to forward at once
    pub fn apply(&mut self, chunk: &Value) -> Result<Option<String>, String> {
        if let Some(e) = chunk.get("error") {
            let m = e.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| e.to_string());
            self.error = Some(m);
            return Ok(None);
        }
        let Some(choice) = chunk.get("choices").and_then(Value::as_array).and_then(|a| a.first()) else {
            return Ok(None); // usage-only chunk and the like
        };
        if let Some(f) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish = Some(f.to_string());
        }
        let Some(delta) = choice.get("delta").or_else(|| choice.get("message")) else {
            return Ok(None);
        };
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for (pos, c) in calls.iter().enumerate() {
                let idx = c.get("index").and_then(Value::as_u64).unwrap_or(pos as u64);
                if !self.calls.contains_key(&idx) && self.calls.len() >= CALLS_MAX {
                    return Err(format!("Agent: the model asked for more than {CALLS_MAX} tool calls at once"));
                }
                let e = self.calls.entry(idx).or_default();
                if let Some(id) = c.get("id").and_then(Value::as_str) {
                    if e.id.is_empty() {
                        e.id = id.to_string();
                    }
                }
                if let Some(f) = c.get("function") {
                    if let Some(n) = f.get("name").and_then(Value::as_str) {
                        if e.name.is_empty() {
                            e.name = n.to_string();
                        } else if e.name != n {
                            e.name.push_str(n); // a provider that streams the name in pieces
                        }
                    }
                    if let Some(a) = f.get("arguments") {
                        match a {
                            Value::String(s) => e.args.push_str(s),
                            Value::Object(_) => e.args.push_str(&a.to_string()),
                            _ => {}
                        }
                        if e.args.len() > ARGS_MAX {
                            return Err(format!("Agent: tool call arguments over {} MiB", ARGS_MAX >> 20));
                        }
                    }
                }
            }
        }
        match delta.get("content").and_then(Value::as_str) {
            Some(t) if !t.is_empty() => {
                self.text.push_str(t);
                Ok(Some(t.to_string()))
            }
            _ => Ok(None),
        }
    }

    /// the calls in order, each with an id (a provider that sends none gets a generated one)
    pub fn calls(&self) -> Vec<Call> {
        self.calls
            .iter()
            .map(|(i, c)| {
                let mut c = c.clone();
                if c.id.is_empty() {
                    c.id = format!("call_{i}");
                }
                if c.args.trim().is_empty() {
                    c.args = "{}".into();
                }
                c
            })
            .collect()
    }

    /// the assistant message to append to the history
    pub fn message(&self) -> Value {
        let calls = self.calls();
        let mut m = json!({"role": "assistant", "content": if self.text.is_empty() && !calls.is_empty() { Value::Null } else { json!(self.text) }});
        if !calls.is_empty() {
            m["tool_calls"] = Value::Array(
                calls.iter().map(|c| json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": c.args}})).collect(),
            );
        }
        m
    }

    /// the model wants tools run (some providers say "stop" yet send calls)
    pub fn wants_tools(&self) -> bool {
        !self.calls.is_empty() && self.finish.as_deref() != Some("length")
    }
}

/// why a model call failed, for the loop and the error card
#[derive(Debug, Clone, PartialEq)]
pub enum Fail {
    /// try again after this long
    Retry(Duration, String),
    /// the model / endpoint rejects tool calling (named)
    NoTools(String),
    /// an error card: final
    Fatal(String),
    Cancelled,
}

/// does an error message say the model cannot do tools?
pub fn mentions_tools(msg: &str) -> bool {
    let m = msg.to_ascii_lowercase();
    m.contains("tool") || m.contains("function call") || m.contains("functions") || m.contains("function_call")
}

pub fn no_tools_text(model: &str) -> String {
    format!("model {model} does not support tool calling — the Agent needs a model with tool (function) calling; pick another model")
}

/// the message an endpoint put in its JSON error body, else the body itself (truncated)
pub fn err_message(body: &str) -> String {
    let m = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("message").and_then(Value::as_str).map(str::to_string).or_else(|| e.as_str().map(str::to_string)))
                .or_else(|| v.get("message").and_then(Value::as_str).map(str::to_string))
        })
        .unwrap_or_else(|| body.to_string());
    let mut m = m.trim().to_string();
    if m.chars().count() > 500 {
        m = m.chars().take(500).collect::<String>() + "…";
    }
    m
}

/// backoff of attempt n (0-based): 1 s, 2 s, 4 s; Retry-After wins when given (≤ 30 s)
pub fn backoff(n: u32, retry_after: Option<u64>) -> Duration {
    match retry_after {
        Some(s) => Duration::from_secs(s.min(RETRY_AFTER_MAX)),
        None => Duration::from_secs(1u64 << n.min(5)),
    }
}

/// a failed request, classified
pub fn classify(e: &NetErr, n: u32, model: &str, tools: bool) -> Fail {
    match e {
        NetErr::Cancelled => Fail::Cancelled,
        NetErr::Status { code, retry_after, body } => {
            let msg = err_message(body);
            if *code == 429 || (500..600).contains(code) {
                Fail::Retry(backoff(n, *retry_after), format!("HTTP {code}: {msg}"))
            } else if tools && (*code == 400 || *code == 404 || *code == 422 || *code == 501) && mentions_tools(&msg) {
                Fail::NoTools(no_tools_text(model))
            } else {
                Fail::Fatal(format!("HTTP {code}: {msg}"))
            }
        }
        NetErr::Refused(s) => Fail::Fatal(s.clone()),
        NetErr::Other(s) => Fail::Retry(backoff(n, None), s.clone()),
    }
}

/// one model call with retries; `on_text` gets each text delta as it arrives; `wait` sleeps
/// (a test passes a no-op) and returns false when the run was cancelled meanwhile
#[allow(clippy::too_many_arguments)]
pub fn complete(
    t: &dyn Transport,
    url: &str,
    key: Option<&Key>,
    model: &str,
    body: Vec<u8>,
    tools: bool,
    cancel: &Cancel,
    on_text: &mut dyn FnMut(&str),
    on_retry: &mut dyn FnMut(u32, &str),
    wait: &dyn Fn(Duration, &Cancel) -> bool,
) -> Result<Turn, Fail> {
    let mut n = 0;
    loop {
        if cancel.is() {
            return Err(Fail::Cancelled);
        }
        let mut sse = Sse::new();
        let mut turn = Turn::default();
        let mut streamed = false;
        let req = Req { url: url.to_string(), key, body: Some(body.clone()), io_timeout_s: super::net::IO_TIMEOUT_S };
        let r = t.send(&req, cancel, &mut |chunk: &[u8]| {
            for ev in sse.feed(chunk)? {
                if let Ev::Data(d) = ev {
                    let v: Value = match serde_json::from_str(&d) {
                        Ok(v) => v,
                        Err(_) => continue, // a non-JSON event (some proxies send pings)
                    };
                    if let Some(txt) = turn.apply(&v)? {
                        streamed = true;
                        on_text(&txt);
                    }
                    if !turn.calls.is_empty() {
                        streamed = true;
                    }
                }
            }
            Ok(())
        });
        if r.is_ok() {
            for ev in sse.finish() {
                if let Ev::Data(d) = ev {
                    if let Ok(v) = serde_json::from_str::<Value>(&d) {
                        if let Some(txt) = turn.apply(&v).map_err(Fail::Fatal)? {
                            on_text(&txt);
                        }
                    }
                }
            }
        }
        let fail = match r {
            Ok(()) => {
                if let Some(e) = turn.error.take() {
                    let e = super::net::redact(&e, key);
                    if tools && mentions_tools(&e) && turn.calls.is_empty() && turn.text.is_empty() {
                        return Err(Fail::NoTools(no_tools_text(model)));
                    }
                    return Err(Fail::Fatal(format!("the endpoint reported: {e}")));
                }
                return Ok(turn);
            }
            Err(e) => classify(&e, n, model, tools),
        };
        match fail {
            Fail::Retry(d, why) if n < RETRIES && !streamed => {
                on_retry(n + 1, &why);
                if !wait(d, cancel) {
                    return Err(Fail::Cancelled);
                }
                n += 1;
            }
            Fail::Retry(_, why) => return Err(Fail::Fatal(if streamed { format!("the stream broke: {why}") } else { why })),
            other => return Err(other),
        }
    }
}

/// sleep in small steps so a cancel ends the wait at once
pub fn sleep(d: Duration, cancel: &Cancel) -> bool {
    let end = std::time::Instant::now() + d;
    while std::time::Instant::now() < end {
        if cancel.is() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50).min(end.saturating_duration_since(std::time::Instant::now())));
    }
    !cancel.is()
}

/// the model list of an endpoint's GET {base}/models (the settings "fetch /models" helper)
pub fn parse_models(body: &[u8]) -> Result<Vec<String>, String> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "Agent: /models did not return JSON".to_string())?;
    let arr = v.get("data").or_else(|| v.get("models")).and_then(Value::as_array).ok_or("Agent: /models has no model list")?;
    let mut ids: Vec<String> = arr
        .iter()
        .filter_map(|m| m.get("id").or_else(|| m.get("name")).and_then(Value::as_str).map(str::to_string).or_else(|| m.as_str().map(str::to_string)))
        .filter(|s| !s.is_empty() && s.len() <= super::cfg::MODEL_ID_MAX)
        .collect();
    ids.sort();
    ids.dedup();
    ids.truncate(500);
    Ok(ids)
}

#[cfg(test)]
pub mod sse_fixture {
    //! SSE bytes the way OpenAI-compatible servers send them
    use serde_json::json;
    pub fn text(parts: &[&str]) -> Vec<u8> {
        let mut s = String::new();
        for p in parts {
            s.push_str(&format!("data: {}\n\n", json!({"choices":[{"index":0,"delta":{"content":p},"finish_reason":null}]})));
        }
        s.push_str(&format!("data: {}\n\n", json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})));
        s.push_str("data: [DONE]\n\n");
        s.into_bytes()
    }
    /// streamed tool calls: (index, id, name, argument pieces)
    pub fn calls(calls: &[(u64, &str, &str, &[&str])]) -> Vec<u8> {
        let mut s = String::new();
        for (i, id, name, parts) in calls {
            s.push_str(&format!("data: {}\n\n", json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":i,"id":id,"type":"function","function":{"name":name,"arguments":""}}]}}]})));
            for p in parts.iter() {
                s.push_str(&format!("data: {}\n\n", json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":i,"function":{"arguments":p}}]}}]})));
            }
        }
        s.push_str(&format!("data: {}\n\n", json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]})));
        s.push_str("data: [DONE]\n\n");
        s.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::super::net::fake::{Answer, Fake};
    use super::sse_fixture as fx;
    use super::*;

    fn nowait(_: Duration, c: &Cancel) -> bool {
        !c.is()
    }

    #[test]
    fn agentchat_sse_parses_split_crlf_comments_multiline_and_done() {
        let mut p = Sse::new();
        let mut evs = Vec::new();
        let raw = b": keep-alive\r\nevent: x\r\ndata: {\"a\":\r\ndata: 1}\r\n\r\ndata: [DONE]\r\n\r\ndata: after\n\n";
        for b in raw.chunks(3) {
            evs.extend(p.feed(b).unwrap());
        }
        assert_eq!(evs, vec![Ev::Data("{\"a\":\ndata: 1}".replace("\ndata: ", "\n")), Ev::Done]);
        assert!(p.done());
        // a provider without blank lines between events
        let mut p = Sse::new();
        let evs = p.feed(b"data: {\"x\":1}\ndata: {\"x\":2}\ndata: [DONE]\n").unwrap();
        assert_eq!(evs, vec![Ev::Data("{\"x\":1}".into()), Ev::Data("{\"x\":2}".into()), Ev::Done]);
        // the last event without its trailing blank line
        let mut p = Sse::new();
        assert!(p.feed(b"data: partial").unwrap().is_empty());
        assert_eq!(p.finish(), vec![Ev::Data("partial".into())]);
        // a hostile endless line
        let mut p = Sse::new();
        assert!(p.feed(&vec![b'a'; LINE_MAX + 1]).is_err());
    }

    #[test]
    fn agentchat_turn_assembles_parallel_streamed_tool_calls() {
        let mut t = Turn::default();
        let mut p = Sse::new();
        let raw = fx::calls(&[(0, "call_a", "note_read", &["{\"pa", "th\":\"a.md\"}"][..]), (1, "call_b", "search", &["{\"query\":", "\"x\"}"][..])]);
        for ev in p.feed(&raw).unwrap() {
            if let Ev::Data(d) = ev {
                t.apply(&serde_json::from_str(&d).unwrap()).unwrap();
            }
        }
        let c = t.calls();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0], Call { id: "call_a".into(), name: "note_read".into(), args: "{\"path\":\"a.md\"}".into() });
        assert_eq!(c[1].args, "{\"query\":\"x\"}");
        assert!(t.wants_tools());
        let m = t.message();
        assert_eq!(m["content"], Value::Null);
        assert_eq!(m["tool_calls"][1]["function"]["name"], "search");
        // interleaved deltas by index
        let mut t = Turn::default();
        for (i, a) in [(1, "{\"b\""), (0, "{\"a\""), (1, ":2}"), (0, ":1}")] {
            t.apply(&json!({"choices":[{"delta":{"tool_calls":[{"index":i,"function":{"name": if i==0 {"x"} else {"y"},"arguments":a}}]}}]})).unwrap();
        }
        assert_eq!(t.calls()[0].args, "{\"a\":1}");
        assert_eq!(t.calls()[1].args, "{\"b\":2}");
        assert_eq!(t.calls()[0].id, "call_0");
    }

    #[test]
    fn agentchat_body_has_stream_tools_and_function_schemas() {
        let def = json!({"name":"note_read","description":"Read a note","inputSchema":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}});
        let tool = fn_schema(&def).unwrap();
        assert_eq!(tool["type"], "function");
        assert_eq!(tool["function"]["parameters"]["required"][0], "path");
        let b: Value = serde_json::from_slice(&body("m1", &[json!({"role":"user","content":"hi"})], &[tool])).unwrap();
        assert_eq!(b["stream"], true);
        assert_eq!(b["model"], "m1");
        assert_eq!(b["tool_choice"], "auto");
        assert_eq!(b["tools"][0]["function"]["name"], "note_read");
    }

    #[test]
    fn agentchat_complete_streams_text_and_retries_429_then_5xx() {
        let f = Fake::new(vec![
            Answer::Status(429, Some(2), r#"{"error":{"message":"slow down"}}"#),
            Answer::Status(503, None, "busy"),
            Answer::Ok(vec![fx::text(&["Hel", "lo"])]),
        ]);
        let k = Key::for_test("sk-test-XYZ");
        let (mut got, mut retries) = (Vec::new(), Vec::new());
        let t = complete(&f, "http://127.0.0.1:9/v1/chat/completions", Some(&k), "m", b"{}".to_vec(), true, &Cancel::new(), &mut |d: &str| got.push(d.to_string()), &mut |n: u32, why: &str| retries.push((n, why.to_string())), &nowait).unwrap();
        assert_eq!(got, vec!["Hel", "lo"]);
        assert_eq!(t.text, "Hello");
        assert_eq!(retries.len(), 2);
        assert!(retries[0].1.contains("slow down"));
        assert_eq!(f.seen.lock().unwrap()[0].1.as_deref(), Some("Bearer sk-test-XYZ"));
        assert_eq!(backoff(0, Some(2)), Duration::from_secs(2));
        assert_eq!(backoff(0, Some(999)), Duration::from_secs(RETRY_AFTER_MAX));
        assert_eq!(backoff(2, None), Duration::from_secs(4));
    }

    #[test]
    fn agentchat_complete_gives_up_after_retries_and_never_retries_4xx() {
        let f = Fake::new((0..=RETRIES).map(|_| Answer::Status(500, None, "boom")).collect());
        let r = complete(&f, "https://h/v1/chat/completions", None, "m", vec![], true, &Cancel::new(), &mut |_: &str| {}, &mut |_: u32, _: &str| {}, &nowait);
        assert!(matches!(r, Err(Fail::Fatal(ref s)) if s.contains("500")));
        assert_eq!(f.seen.lock().unwrap().len(), (RETRIES + 1) as usize);
        let f = Fake::new(vec![Answer::Status(401, None, r#"{"error":{"message":"Incorrect API key provided: sk-test-SECRET99"}}"#)]);
        let k = Key::for_test("sk-test-SECRET99");
        let r = complete(&f, "https://h/v1/chat/completions", Some(&k), "m", vec![], true, &Cancel::new(), &mut |_: &str| {}, &mut |_: u32, _: &str| {}, &nowait);
        match r {
            Err(Fail::Fatal(s)) => {
                assert!(s.contains("401"), "{s}");
                assert!(!s.contains("SECRET99"), "key leaked into the error card: {s}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(f.seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn agentchat_tools_rejected_names_the_model_and_has_no_fallback() {
        let f = Fake::new(vec![Answer::Status(400, None, r#"{"error":{"message":"tools is not supported for this model"}}"#)]);
        let r = complete(&f, "https://h/v1/chat/completions", None, "tiny-1b", vec![], true, &Cancel::new(), &mut |_: &str| {}, &mut |_: u32, _: &str| {}, &nowait);
        assert_eq!(r.unwrap_err(), Fail::NoTools(no_tools_text("tiny-1b")));
        assert!(no_tools_text("tiny-1b").contains("tiny-1b"));
        assert_eq!(f.seen.lock().unwrap().len(), 1, "no second request without tools");
        // the same message inside a 200 stream
        let f = Fake::new(vec![Answer::Ok(vec![b"data: {\"error\":{\"message\":\"This model does not support function calling\"}}\n\n".to_vec()])]);
        let r = complete(&f, "https://h/v1/chat/completions", None, "tiny-1b", vec![], true, &Cancel::new(), &mut |_: &str| {}, &mut |_: u32, _: &str| {}, &nowait);
        assert!(matches!(r, Err(Fail::NoTools(_))));
        // a 400 about something else is a plain error card
        let f = Fake::new(vec![Answer::Status(400, None, r#"{"error":{"message":"context length exceeded"}}"#)]);
        let r = complete(&f, "https://h/v1/chat/completions", None, "m", vec![], true, &Cancel::new(), &mut |_: &str| {}, &mut |_: u32, _: &str| {}, &nowait);
        assert!(matches!(r, Err(Fail::Fatal(ref s)) if s.contains("context length")));
    }

    #[test]
    fn agentchat_complete_cancel_stops_the_stream_and_the_backoff() {
        let f = Fake::new(vec![Answer::Ok(vec![fx::text(&["a"]), fx::text(&["b"])])]);
        *f.cancel_after.lock().unwrap() = Some(1);
        let mut got = String::new();
        let c = Cancel::new();
        let r = complete(&f, "https://h/v1/chat/completions", None, "m", vec![], true, &c, &mut |d: &str| got.push_str(d), &mut |_: u32, _: &str| {}, &nowait);
        assert_eq!(r.unwrap_err(), Fail::Cancelled);
        assert_eq!(got, "a");
        let c = Cancel::new();
        c.cancel();
        assert!(!sleep(Duration::from_secs(5), &c));
    }

    #[test]
    fn agentchat_parse_models_reads_openai_and_ollama_shapes() {
        assert_eq!(parse_models(br#"{"object":"list","data":[{"id":"b"},{"id":"a"},{"id":"a"}]}"#).unwrap(), vec!["a", "b"]);
        assert_eq!(parse_models(br#"{"models":[{"name":"llama3"}]}"#).unwrap(), vec!["llama3"]);
        assert!(parse_models(b"<html>").is_err());
    }
}
