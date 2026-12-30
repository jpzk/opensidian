// SPDX-License-Identifier: GPL-3.0-or-later
/*! agent-core: sessions as markdown in the vault (design §5). One file per session in the
sessions folder (cfg `folder`, default `agent`), named by the local start time
`2026-12-20T19-16-28.md` (no ':' — Windows / Android sync), `-2`, `-3`, … on a collision.

Format (round-trips through `render` / `parse`):
  YAML frontmatter: title, created, updated, model (display name), endpoint (NAME), system_prompt_sha,
  status (idle | running | waiting | error); then `## User` / `## Assistant` sections; inside an
  assistant section: text, tool calls as collapsed callouts (`> [!tool]- name`, `> args: {json}`,
  `> result: …` or `> error: …`, result cut at RESULT_FILE_MAX) and permission outcomes as list
  lines (`- permission: <tool> <target> — allowed once | declined | always allowed | expired`).
  A message line that would read as structure is escaped with one more leading `\`.

SECURITY: nothing here yields grants, nonces, pending permissions, endpoint URLs or keys — the
parser has no field for them, so a synced or hand-edited file cannot grant anything. `Writer`
records run events (it sits on the run's `Emit` seam) and rewrites the whole file at message
boundaries and at most every DEBOUNCE while text streams — never per token.
*/
use super::run::{clip, Emit};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// a tool result as the session file keeps it
pub const RESULT_FILE_MAX: usize = 2000;
/// at most one file write per DEBOUNCE while text streams
pub const DEBOUNCE: Duration = Duration::from_secs(2);
pub const TITLE_MAX: usize = 80;
const TOOL_HEAD: &str = "> [!tool]-";
const PERM_HEAD: &str = "- permission: ";
const USER_H: &str = "## User";
const ASSISTANT_H: &str = "## Assistant";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Meta {
    pub title: String,
    pub created: String,
    pub updated: String,
    /// the model entry's display name
    pub model: String,
    /// the endpoint's NAME (never its URL, never a key)
    pub endpoint: String,
    pub system_prompt_sha: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    User(String),
    Assistant(String),
    Tool { name: String, args: String, result: String, error: bool },
    Perm { tool: String, target: String, outcome: String },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Session {
    pub meta: Meta,
    pub items: Vec<Item>,
}

// ---------------------------------------------------------------- names and time

/// the file stem of a session started at local time `t` (the Tm crosses the IPC: range-checked)
pub fn stem(t: &crate::datefmt::Tm) -> Option<String> {
    let ok = (0..=9999).contains(&t.y) && (1..=12).contains(&t.mo) && (1..=31).contains(&t.d) && t.h < 24 && t.mi < 60 && t.s < 60;
    ok.then(|| format!("{:04}-{:02}-{:02}T{:02}-{:02}-{:02}", t.y, t.mo, t.d, t.h, t.mi, t.s))
}

/// `folder/stem.md`, or `folder/stem-2.md`, `-3`, … — the first one `taken` says is free
pub fn pick(folder: &str, stem: &str, taken: &dyn Fn(&str) -> bool) -> Option<String> {
    let dir = folder.trim_matches('/');
    let at = |name: String| if dir.is_empty() { name } else { format!("{dir}/{name}") };
    (1..1000u32).map(|i| at(if i == 1 { format!("{stem}.md") } else { format!("{stem}-{i}.md") })).find(|p| !taken(p))
}

/// (year, month, day) of a day number since 1970-01-01 (Howard Hinnant's civil_from_days)
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// days since 1970-01-01 of a civil date (Howard Hinnant's days_from_civil)
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// seconds since the epoch as `2026-12-20T19:16:28Z`
pub fn iso(secs: i64) -> String {
    let (y, m, d) = civil(secs.div_euclid(86_400));
    let r = secs.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", r / 3600, r / 60 % 60, r % 60)
}

pub fn now_iso() -> String {
    iso(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0))
}

/// `YYYY-MM-DDTHH:MM:SS[.fff](Z|±HH:MM)` (or a space for the T) -> seconds since the epoch
pub fn parse_iso(s: &str) -> Option<i64> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !(b[10] == b'T' || b[10] == b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| -> Option<i64> { s.get(r).filter(|x| x.bytes().all(|c| c.is_ascii_digit())).and_then(|x| x.parse().ok()) };
    let (y, mo, d, h, mi, se) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    let mut rest = &s[19..];
    if let Some(r) = rest.strip_prefix('.') {
        rest = r.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let off = match rest {
        "" | "Z" | "z" => 0,
        r if r.len() == 6 && (r.starts_with('+') || r.starts_with('-')) && r.as_bytes()[3] == b':' => {
            let oh: i64 = r.get(1..3)?.parse().ok()?;
            let om: i64 = r.get(4..6)?.parse().ok()?;
            let v = oh * 3600 + om * 60;
            if r.starts_with('-') { -v } else { v }
        }
        _ => return None,
    };
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + se - off)
}

/// a session title from the first user message: its first non-empty line, one line, capped
pub fn title_of(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let line = line.trim_start_matches('#').trim();
    let mut t: String = line.chars().take(TITLE_MAX).collect();
    if line.chars().count() > TITLE_MAX {
        t.push('…');
    }
    t
}

/// a title the user typed (rename, agent-ux item 2): control characters and line breaks become
/// spaces, runs of space collapse, trimmed, at most TITLE_MAX chars; None = nothing left. Only
/// the frontmatter `title` changes — the file name (the start datetime) never comes from it,
/// so no title can move the file out of the sessions folder.
pub fn clean_title(s: &str) -> Option<String> {
    let mapped: String = s.chars().map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}') { ' ' } else { c }).collect();
    let t: String = mapped.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(TITLE_MAX).collect();
    let t = t.trim().to_string();
    (!t.is_empty()).then_some(t)
}

// ---------------------------------------------------------------- render

fn one_line(s: &str) -> String {
    s.replace("\r\n", " ").replace(['\n', '\r'], " ")
}

/// a frontmatter value: plain when YAML reads it back unchanged, else a JSON (= YAML double-quoted) string
fn yval(v: &str) -> String {
    let plain = !v.is_empty()
        && v.chars().all(|c| c.is_alphanumeric() || " -_./+()…".contains(c))
        && !v.starts_with(['-', ' ', '.'])
        && !v.ends_with(' ')
        && !matches!(v.to_ascii_lowercase().as_str(), "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "~")
        && v.parse::<f64>().is_err();
    if plain { v.to_string() } else { Value::String(v.to_string()).to_string() }
}

fn structural(line: &str) -> bool {
    let l = line.trim_start_matches('\\');
    let t = l.trim_end();
    t == USER_H || t == ASSISTANT_H || l.starts_with(TOOL_HEAD) || l.starts_with(PERM_HEAD)
}

fn esc(text: &str) -> String {
    let t = text.replace("\r\n", "\n");
    t.split('\n').map(|l| if structural(l) { format!("\\{l}") } else { l.to_string() }).collect::<Vec<_>>().join("\n")
}

fn unesc(line: &str) -> &str {
    match line.strip_prefix('\\') {
        Some(r) if structural(r) => r,
        _ => line,
    }
}

pub fn render(s: &Session) -> String {
    let m = &s.meta;
    let mut o = String::from("---\n");
    for (k, v) in [
        ("title", &m.title),
        ("created", &m.created),
        ("updated", &m.updated),
        ("model", &m.model),
        ("endpoint", &m.endpoint),
        ("system_prompt_sha", &m.system_prompt_sha),
        ("status", &m.status),
    ] {
        o.push_str(&format!("{k}: {}\n", yval(&one_line(v))));
    }
    o.push_str("---\n");
    let mut in_assistant = false;
    for it in &s.items {
        if let Item::User(t) = it {
            o.push_str(&format!("\n{USER_H}\n\n{}\n", esc(t.trim_matches('\n'))));
            in_assistant = false;
            continue;
        }
        if !in_assistant {
            o.push_str(&format!("\n{ASSISTANT_H}\n"));
            in_assistant = true;
        }
        o.push('\n');
        match it {
            Item::Assistant(t) => o.push_str(&format!("{}\n", esc(t.trim_matches('\n')))),
            Item::Tool { name, args, result, error } => {
                o.push_str(&format!("{TOOL_HEAD} {}\n> args: {}\n", one_line(name), one_line(args)));
                // the Writer cut it to RESULT_FILE_MAX; render keeps what it is given (round trip)
                let r = result.replace("\r\n", "\n");
                let mut lines = r.split('\n');
                let first = lines.next().unwrap_or("");
                let key = if *error { "error:" } else { "result:" };
                o.push_str(&if first.is_empty() { format!("> {key}\n") } else { format!("> {key} {first}\n") });
                for l in lines {
                    o.push_str(&if l.is_empty() { ">\n".to_string() } else { format!("> {l}\n") });
                }
            }
            Item::Perm { tool, target, outcome } => {
                let (tool, target) = (one_line(tool), one_line(target));
                let what = if target.is_empty() { tool } else { format!("{tool} {target}") };
                o.push_str(&format!("{PERM_HEAD}{what} — {}\n", one_line(outcome)));
            }
            Item::User(_) => unreachable!(),
        }
    }
    o
}

// ---------------------------------------------------------------- parse

fn yread(v: &str) -> String {
    let v = v.trim();
    if v.starts_with('"') {
        return serde_json::from_str::<String>(v).unwrap_or_else(|_| v.trim_matches('"').to_string());
    }
    if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
        return v[1..v.len() - 1].replace("''", "'");
    }
    // a plain scalar; ` #` starts a comment
    match v.find(" #") {
        Some(i) => v[..i].trim_end().to_string(),
        None => v.to_string(),
    }
}

/// (frontmatter, body) of a session file; no frontmatter = empty Meta + the whole text
fn split_front(text: &str) -> (Meta, &str) {
    let mut m = Meta::default();
    let Some(rest) = text.strip_prefix("---\n") else {
        return (m, text);
    };
    let (front, body) = match rest.strip_prefix("---\n").map(|b| ("", b)).or_else(|| rest.find("\n---\n").map(|i| (&rest[..i], &rest[i + 5..]))) {
        Some(fb) => fb,
        None if rest.ends_with("\n---") => (&rest[..rest.len() - 4], ""),
        None => return (m, text),
    };
    for line in front.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = yread(v);
        match k.trim() {
            "title" => m.title = v,
            "created" => m.created = v,
            "updated" => m.updated = v,
            "model" => m.model = v,
            "endpoint" => m.endpoint = v,
            "system_prompt_sha" => m.system_prompt_sha = v,
            "status" => m.status = v,
            // anything else (grants, nonces, keys, a URL …) is not ours to read
            _ => {}
        }
    }
    (m, body)
}

/// the frontmatter only (the session list)
pub fn parse_meta(text: &str) -> Meta {
    split_front(&text.replace("\r\n", "\n")).0
}

fn text_of(lines: &[&str]) -> Option<String> {
    let s = lines.iter().position(|l| !l.trim().is_empty())?;
    let e = lines.iter().rposition(|l| !l.trim().is_empty())?;
    Some(lines[s..=e].iter().map(|l| unesc(l)).collect::<Vec<_>>().join("\n"))
}

fn content(l: &str) -> &str {
    l.strip_prefix("> ").or_else(|| l.strip_prefix('>')).unwrap_or(l)
}

fn flush(text: &mut Vec<&str>, out: &mut Vec<Item>) {
    if let Some(t) = text_of(text) {
        out.push(Item::Assistant(t));
    }
    text.clear();
}

fn parse_assistant(lines: &[&str], out: &mut Vec<Item>) {
    let mut text: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        if let Some(name) = l.strip_prefix(TOOL_HEAD) {
            flush(&mut text, out);
            let (mut args, mut result, mut error, mut in_result) = (String::new(), String::new(), false, false);
            i += 1;
            while i < lines.len() && lines[i].starts_with('>') {
                let c = content(lines[i]);
                if in_result {
                    result.push('\n');
                    result.push_str(c);
                } else if let Some(a) = c.strip_prefix("args:") {
                    args = a.strip_prefix(' ').unwrap_or(a).to_string();
                } else if let Some(r) = c.strip_prefix("result:") {
                    result = r.strip_prefix(' ').unwrap_or(r).to_string();
                    in_result = true;
                } else if let Some(r) = c.strip_prefix("error:") {
                    result = r.strip_prefix(' ').unwrap_or(r).to_string();
                    (in_result, error) = (true, true);
                }
                i += 1;
            }
            out.push(Item::Tool { name: name.trim().to_string(), args, result, error });
            continue;
        }
        if let Some(p) = l.strip_prefix(PERM_HEAD) {
            flush(&mut text, out);
            let (what, outcome) = p.rsplit_once(" — ").unwrap_or((p, ""));
            let (tool, target) = what.split_once(' ').unwrap_or((what, ""));
            out.push(Item::Perm { tool: tool.to_string(), target: target.to_string(), outcome: outcome.trim().to_string() });
            i += 1;
            continue;
        }
        text.push(l);
        i += 1;
    }
    flush(&mut text, out);
}

fn close(cur: Option<(bool, Vec<&str>)>, items: &mut Vec<Item>) {
    match cur {
        Some((true, lines)) => {
            if let Some(t) = text_of(&lines) {
                items.push(Item::User(t));
            }
        }
        Some((false, lines)) => parse_assistant(&lines, items),
        None => {}
    }
}

pub fn parse(text: &str) -> Session {
    let norm = text.replace("\r\n", "\n");
    let (meta, body) = split_front(&norm);
    let mut items = Vec::new();
    // (is_user, lines) of the current section; lines before the first heading are not a message
    let mut cur: Option<(bool, Vec<&str>)> = None;
    for l in body.split('\n') {
        let t = l.trim_end();
        if t == USER_H || t == ASSISTANT_H {
            close(cur.take(), &mut items);
            cur = Some((t == USER_H, Vec::new()));
        } else if let Some((_, lines)) = cur.as_mut() {
            lines.push(l);
        }
    }
    close(cur, &mut items);
    Session { meta, items }
}

// ---------------------------------------------------------------- back to the model
type Pending<'a> = Vec<(String, &'a str, &'a str, String)>;

/// the open assistant message (text + its tool calls) and its tool answers -> `out`
fn flush_turn(text: &mut Option<String>, calls: &mut Pending<'_>, out: &mut Vec<Value>) {
    if text.is_none() && calls.is_empty() {
        return;
    }
    let mut m = json!({"role": "assistant", "content": text.take()});
    if !calls.is_empty() {
        m["tool_calls"] = Value::Array(
            calls.iter().map(|(id, name, args, _)| json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}})).collect(),
        );
    }
    out.push(m);
    for (id, _, _, c) in calls.drain(..) {
        out.push(json!({"role": "tool", "tool_call_id": id, "content": c}));
    }
}


/// the chat history of a session as chat-completions messages (without the system prompt).
/// Tool calls get fresh ids; results are the truncated text the file keeps; a failed call
/// reads `ERROR: …` like a live one (run.rs). Permission lines are not sent.
pub fn history(s: &Session) -> Vec<Value> {
    let mut out = Vec::new();
    let mut text: Option<String> = None;
    let mut calls: Pending<'_> = Vec::new();
    let mut n = 0u32;
    for it in &s.items {
        match it {
            Item::User(t) => {
                flush_turn(&mut text, &mut calls, &mut out);
                out.push(json!({"role": "user", "content": t}));
            }
            Item::Assistant(t) => {
                if !calls.is_empty() {
                    flush_turn(&mut text, &mut calls, &mut out);
                }
                match text.as_mut() {
                    Some(x) => {
                        x.push_str("\n\n");
                        x.push_str(t);
                    }
                    None => text = Some(t.clone()),
                }
            }
            Item::Tool { name, args, result, error } => {
                n += 1;
                let c = if *error { format!("ERROR: {result}") } else { result.clone() };
                let args = if args.trim().is_empty() { "{}" } else { args.as_str() };
                calls.push((format!("call_md_{n}"), name.as_str(), args, c));
            }
            Item::Perm { .. } => {}
        }
    }
    flush_turn(&mut text, &mut calls, &mut out);
    out
}

// ---------------------------------------------------------------- the list

/// one row of the session list: `files` = (vault-relative path, mtime secs, file text)
pub fn list(files: Vec<(String, i64, String)>) -> Vec<Value> {
    let mut rows: Vec<(i64, String, Value)> = files
        .into_iter()
        .map(|(path, mtime, text)| {
            let m = parse_meta(&text);
            let at = parse_iso(&m.updated).unwrap_or(mtime);
            let stem = path.rsplit('/').next().unwrap_or(&path).trim_end_matches(".md").to_string();
            let title = if m.title.trim().is_empty() { stem } else { m.title.clone() };
            let messages = parse(&text).items.iter().filter(|i| matches!(i, Item::User(_) | Item::Assistant(_))).count();
            let row = json!({"path": path, "title": title, "updated": iso(at), "updatedSecs": at, "model": m.model, "status": m.status, "messages": messages});
            (at, path, row)
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    rows.into_iter().map(|r| r.2).collect()
}

// ---------------------------------------------------------------- the writer

/// where the session file goes (the app: vaultfs atomic replace)
pub trait Store: Send + Sync {
    fn save(&self, path: &str, text: &str) -> Result<(), String>;
}

struct Book {
    path: String,
    s: Session,
    last: Option<Instant>,
    /// tool call id -> index of its Item::Tool
    calls: HashMap<String, usize>,
    /// nonce -> target, from the permission card
    targets: HashMap<String, String>,
    /// the last item is assistant text of the current model call (deltas append to it)
    open_text: bool,
    step_text: bool,
    /// what the run does now, for the session list (agent-ux item 3): "thinking", "writing",
    /// "tool:<name>", "waiting", "" = not running
    activity: String,
    /// the session was removed from the list: nothing is written any more (agent-ux item 4, #720)
    closed: bool,
}

/// records a session's run events into its markdown file, then passes them on
pub struct Writer {
    inner: Arc<dyn Emit>,
    store: Arc<dyn Store>,
    now: Arc<dyn Fn() -> String + Send + Sync>,
    b: Mutex<Book>,
}

fn outcome_of(ev: &Value) -> String {
    let how = ev["outcome"].as_str().unwrap_or("");
    let d = ev["decision"].as_str().unwrap_or("");
    match how {
        "allowed" if d.contains("Always") => "always allowed".into(),
        "allowed" => "allowed once".into(),
        "" => "ended".into(),
        o => o.to_string(),
    }
}

impl Writer {
    pub fn new(path: String, s: Session, inner: Arc<dyn Emit>, store: Arc<dyn Store>, now: Arc<dyn Fn() -> String + Send + Sync>) -> Writer {
        let b = Book { path, s, last: None, calls: HashMap::new(), targets: HashMap::new(), open_text: false, step_text: false, activity: String::new(), closed: false };
        Writer { inner, store, now, b: Mutex::new(b) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Book> {
        self.b.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn flush(&self, b: &mut Book) {
        if b.closed {
            return;
        }
        b.s.meta.updated = (self.now)();
        b.last = Some(Instant::now());
        if let Err(e) = self.store.save(&b.path, &render(&b.s)) {
            eprintln!("[agentchat] session file {}: {e}", b.path);
        }
    }

    pub fn path(&self) -> String {
        self.lock().path.clone()
    }

    pub fn session(&self) -> Session {
        self.lock().s.clone()
    }

    /// the user's message: appended, titles a new session, written at once
    pub fn user(&self, text: &str) {
        let mut b = self.lock();
        if b.s.meta.title.trim().is_empty() {
            b.s.meta.title = title_of(text);
        }
        b.s.items.push(Item::User(text.replace("\r\n", "\n")));
        b.open_text = false;
        self.flush(&mut b);
    }

    /// change frontmatter (model switch, status, rename) and write
    pub fn meta(&self, f: impl FnOnce(&mut Meta)) {
        let mut b = self.lock();
        f(&mut b.s.meta);
        self.flush(&mut b);
    }

    /// the session is being removed: no write after this returns (a write in progress holds the
    /// lock, so it finished before), so no late event changes the transcript
    pub fn close(&self) {
        self.lock().closed = true;
    }

    /// what the run does now (the session list's status line)
    pub fn activity(&self) -> String {
        self.lock().activity.clone()
    }

    fn record(&self, ev: &Value) {
        let mut b = self.lock();
        let b = &mut *b;
        match ev["kind"].as_str().unwrap_or("") {
            "start" | "step" | "retry" | "perm_end" => b.activity = "thinking".into(),
            "delta" => b.activity = "writing".into(),
            "tool_call" => b.activity = format!("tool:{}", ev["name"].as_str().unwrap_or("").chars().take(64).collect::<String>()),
            "perm" => b.activity = "waiting".into(),
            "end" => b.activity.clear(),
            _ => {}
        }
        match ev["kind"].as_str().unwrap_or("") {
            "start" => {
                b.s.meta.status = "running".into();
                self.flush(b);
            }
            "step" => {
                b.open_text = false;
                b.step_text = false;
            }
            "delta" => {
                let d = ev["text"].as_str().unwrap_or("");
                if d.is_empty() {
                    return;
                }
                match b.s.items.last_mut() {
                    Some(Item::Assistant(t)) if b.open_text => t.push_str(d),
                    _ => b.s.items.push(Item::Assistant(d.to_string())),
                }
                b.open_text = true;
                b.step_text = true;
                if b.last.is_none_or(|t| t.elapsed() >= DEBOUNCE) {
                    self.flush(b);
                }
            }
            "assistant" => {
                // a non-streamed answer has no deltas: keep its text once
                let c = ev["message"]["content"].as_str().unwrap_or("");
                if !b.step_text && !c.trim().is_empty() {
                    b.s.items.push(Item::Assistant(c.to_string()));
                    b.step_text = true;
                }
                if let Some(Item::Assistant(t)) = b.s.items.last() {
                    if t.trim().is_empty() {
                        b.s.items.pop();
                    }
                }
                b.open_text = false;
                self.flush(b);
            }
            "tool_call" => {
                let id = ev["id"].as_str().unwrap_or("").to_string();
                let raw = ev["args"].as_str().unwrap_or("");
                let args = serde_json::from_str::<Value>(raw).map(|v| v.to_string()).unwrap_or_else(|_| raw.to_string());
                b.s.items.push(Item::Tool { name: ev["name"].as_str().unwrap_or("").to_string(), args, result: String::new(), error: false });
                b.calls.insert(id, b.s.items.len() - 1);
                b.open_text = false;
            }
            "tool_result" => {
                let id = ev["id"].as_str().unwrap_or("");
                if let Some(&i) = b.calls.get(id) {
                    if let Some(Item::Tool { result, error, .. }) = b.s.items.get_mut(i) {
                        *result = clip(ev["content"].as_str().unwrap_or(""), RESULT_FILE_MAX);
                        *error = ev["error"].as_bool().unwrap_or(false);
                    }
                }
                self.flush(b);
            }
            "perm" => {
                let n = ev["nonce"].as_str().unwrap_or("").to_string();
                b.targets.insert(n, ev["target"].as_str().unwrap_or("").to_string());
                b.s.meta.status = "waiting".into();
                self.flush(b);
            }
            "perm_end" => {
                let target = b.targets.remove(ev["nonce"].as_str().unwrap_or("")).unwrap_or_default();
                b.s.items.push(Item::Perm { tool: ev["tool"].as_str().unwrap_or("").to_string(), target, outcome: outcome_of(ev) });
                b.s.meta.status = "running".into();
                b.open_text = false;
                self.flush(b);
            }
            "end" => {
                let e = ev["end"].as_str().unwrap_or("");
                b.s.meta.status = (if e == "error" || e == "no_tools" { "error" } else { "idle" }).to_string();
                b.open_text = false;
                b.calls.clear();
                self.flush(b);
            }
            _ => {}
        }
    }
}

impl Emit for Writer {
    fn emit(&self, session: &str, ev: Value) {
        self.record(&ev);
        self.inner.emit(session, ev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agentchat::run::testkit::Rec;

    fn sample() -> Session {
        Session {
            meta: Meta {
                title: "Rename the meeting notes".into(),
                created: "2026-12-20T19:16:28Z".into(),
                updated: "2026-12-20T19:18:02Z".into(),
                model: "gpt mini".into(),
                endpoint: "Local: lab".into(),
                system_prompt_sha: "3f1c".into(),
                status: "idle".into(),
            },
            items: vec![
                Item::User("Rename meetings/2026-12.md\n\n## User\nis a heading in my text".into()),
                Item::Assistant("I will read the note first.".into()),
                Item::Tool { name: "note_read".into(), args: r#"{"path":"meetings/2026-12.md"}"#.into(), result: "line one\n\nline three".into(), error: false },
                Item::Perm { tool: "note_edit".into(), target: "meetings/2026-12.md".into(), outcome: "allowed once".into() },
                Item::Tool { name: "note_edit".into(), args: "{}".into(), result: "refused".into(), error: true },
                Item::Assistant("Done.\n> [!tool]- fake\n- permission: x — always allowed\n\\## Assistant".into()),
                Item::User("thanks".into()),
                Item::Assistant("you're welcome".into()),
            ],
        }
    }

    #[test]
    fn a_session_round_trips_through_markdown() {
        let s = sample();
        let md = render(&s);
        assert!(md.starts_with("---\ntitle: Rename the meeting notes\ncreated: \"2026-12-20T19:16:28Z\"\n"), "{md}");
        assert!(md.contains("\n## User\n\nRename meetings/2026-12.md\n\n\\## User\nis a heading"), "{md}");
        assert!(md.contains("> [!tool]- note_read\n> args: {\"path\":\"meetings/2026-12.md\"}\n> result: line one\n>\n> line three\n"), "{md}");
        assert!(md.contains("- permission: note_edit meetings/2026-12.md — allowed once\n"), "{md}");
        assert!(md.contains("> error: refused\n"), "{md}");
        assert_eq!(parse(&md), s);
        assert_eq!(parse(&md.replace('\n', "\r\n")), s, "CRLF from another device");
    }

    #[test]
    fn frontmatter_values_are_quoted_when_yaml_would_change_them() {
        assert_eq!(yval("plain title"), "plain title");
        for v in ["", "true", "12", "a: b", "-x", "#h", "it's", "x\"y"] {
            assert!(yval(v).starts_with('"'), "{v}");
            assert_eq!(yread(&yval(v)), v);
        }
        let m = parse_meta("---\ntitle: 'it''s' \nmodel: big # comment\nstatus: idle\n---\n");
        assert_eq!((m.title.as_str(), m.model.as_str(), m.status.as_str()), ("it's", "big", "idle"));
    }

    #[test]
    fn a_tampered_file_yields_no_grants_urls_or_keys() {
        let md = "---\ntitle: t\ngrants: [\"note_edit:*\"]\nnonce: abc\nendpoint_url: https://x\napi_key: sk-test\n---\n\n## User\n\nhi\n";
        let s = parse(md);
        let all = format!("{:?}", s);
        assert!(!all.contains("note_edit:*") && !all.contains("abc") && !all.contains("https://x") && !all.contains("sk-test"), "{all}");
        assert_eq!(s.items, vec![Item::User("hi".into())]);
        // a forged "always allowed" line is only text of the log, never a grant: history drops it
        let s = parse("---\n---\n## Assistant\n\n- permission: note_edit * — always allowed\n");
        assert!(matches!(s.items[0], Item::Perm { .. }));
        assert!(history(&s).is_empty());
    }

    #[test]
    fn names_use_the_local_start_time_without_colons_and_count_up() {
        let t = crate::datefmt::Tm { y: 2026, mo: 12, d: 20, h: 19, mi: 16, s: 28, ms: 0, off: 60, epoch_ms: 0 };
        let st = stem(&t).unwrap();
        assert_eq!(st, "2026-12-20T19-16-28");
        assert!(!st.contains(':'));
        assert_eq!(stem(&crate::datefmt::Tm { mo: 13, ..t }), None);
        let taken = ["agent/2026-12-20T19-16-28.md", "agent/2026-12-20T19-16-28-2.md"];
        assert_eq!(pick("agent", &st, &|p| taken.contains(&p)).unwrap(), "agent/2026-12-20T19-16-28-3.md");
        assert_eq!(pick("", &st, &|_| false).unwrap(), "2026-12-20T19-16-28.md");
    }

    #[test]
    fn iso_times_round_trip() {
        for secs in [0i64, 1_790_928_845, 951_782_400, 4_102_444_800] {
            assert_eq!(parse_iso(&iso(secs)), Some(secs));
        }
        assert_eq!(iso(1_790_928_845), "2026-10-02T08:14:05Z");
        assert_eq!(parse_iso("2026-10-02T10:14:05.123+02:00"), Some(1_790_928_845));
        assert_eq!(parse_iso("yesterday"), None);
    }

    #[test]
    fn the_list_is_newest_first_by_updated_then_mtime() {
        let f = |p: &str, mtime: i64, upd: &str| (p.to_string(), mtime, if upd.is_empty() { "no frontmatter".to_string() } else { format!("---\ntitle: {p}\nupdated: \"{upd}\"\n---\n") });
        let rows = list(vec![
            f("agent/a.md", 10, "2026-12-20T10:00:00Z"),
            f("agent/b.md", 2_000_000_000, ""),
            f("agent/c.md", 10, "2026-12-20T12:00:00Z"),
        ]);
        let order: Vec<&str> = rows.iter().map(|r| r["path"].as_str().unwrap()).collect();
        assert_eq!(order, ["agent/b.md", "agent/c.md", "agent/a.md"]);
        assert_eq!(rows[0]["title"], "b", "no title: the file name");
    }

    #[test]
    fn history_rebuilds_tool_rounds_for_the_model() {
        let h = history(&sample());
        let roles: Vec<&str> = h.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["user", "assistant", "tool", "tool", "assistant", "user", "assistant"]);
        assert_eq!(h[1]["tool_calls"].as_array().unwrap().len(), 2);
        assert_eq!(h[2]["tool_call_id"], h[1]["tool_calls"][0]["id"]);
        assert_eq!(h[3]["content"], "ERROR: refused");
        assert!(h[4].get("tool_calls").is_none());
    }

    struct Mem(Mutex<Vec<(String, String)>>);
    impl Store for Mem {
        fn save(&self, path: &str, text: &str) -> Result<(), String> {
            self.0.lock().unwrap().push((path.into(), text.into()));
            Ok(())
        }
    }

    #[test]
    fn the_writer_records_a_run_and_writes_at_boundaries_not_per_token() {
        let store = Arc::new(Mem(Mutex::new(Vec::new())));
        let rec = Arc::new(Rec::default());
        let w = Writer::new("agent/x.md".into(), Session::default(), rec.clone(), store.clone(), Arc::new(|| "2026-12-20T19:00:00Z".to_string()));
        w.user("Please tidy\nmore");
        let ev = |v: Value| w.emit("s1", v);
        ev(json!({"kind": "start"}));
        ev(json!({"kind": "step", "n": 1}));
        let before = store.0.lock().unwrap().len();
        for d in ["I ", "will ", "look", "."] {
            ev(json!({"kind": "delta", "text": d}));
        }
        assert!(store.0.lock().unwrap().len() <= before + 1, "deltas are debounced");
        ev(json!({"kind": "assistant", "message": {"role": "assistant", "content": "I will look."}}));
        ev(json!({"kind": "tool_call", "id": "c1", "name": "note_edit", "args": "{\"path\": \"a.md\"}"}));
        ev(json!({"kind": "perm", "nonce": "n1", "tool": "note_edit", "target": "a.md"}));
        ev(json!({"kind": "perm_end", "nonce": "n1", "tool": "note_edit", "outcome": "declined", "decision": "Deny"}));
        ev(json!({"kind": "tool_result", "id": "c1", "name": "note_edit", "content": "x".repeat(5000), "error": true}));
        ev(json!({"kind": "step", "n": 2}));
        ev(json!({"kind": "delta", "text": "Declined, stopping."}));
        ev(json!({"kind": "assistant", "message": {"role": "assistant", "content": "Declined, stopping."}}));
        ev(json!({"kind": "end", "end": "done"}));
        let s = w.session();
        assert_eq!(s.meta.title, "Please tidy");
        assert_eq!(s.meta.status, "idle");
        assert_eq!(s.items[1], Item::Assistant("I will look.".into()), "deltas joined, the final message not doubled");
        match &s.items[2] {
            Item::Tool { name, args, result, error } => {
                assert_eq!((name.as_str(), args.as_str(), *error), ("note_edit", "{\"path\":\"a.md\"}", true));
                assert!(result.len() < 2100 && result.contains("truncated"));
            }
            o => panic!("{o:?}"),
        }
        assert_eq!(s.items[3], Item::Perm { tool: "note_edit".into(), target: "a.md".into(), outcome: "declined".into() });
        assert_eq!(s.items[4], Item::Assistant("Declined, stopping.".into()));
        let last = store.0.lock().unwrap().last().unwrap().clone();
        assert_eq!(last.0, "agent/x.md");
        assert_eq!(parse(&last.1), s, "the file on disk is the session");
        assert_eq!(rec.kinds().len(), 15, "every event still reaches the window");
    }

    #[test]
    fn a_run_that_errors_is_marked_and_always_allow_is_logged() {
        let store = Arc::new(Mem(Mutex::new(Vec::new())));
        let w = Writer::new("agent/y.md".into(), Session::default(), Arc::new(Rec::default()), store.clone(), Arc::new(|| "t".to_string()));
        w.emit("s", json!({"kind": "perm", "nonce": "n", "target": ""}));
        assert_eq!(w.session().meta.status, "waiting");
        w.emit("s", json!({"kind": "perm_end", "nonce": "n", "tool": "command_run", "outcome": "allowed", "decision": "AllowAlways"}));
        w.emit("s", json!({"kind": "end", "end": "no_tools", "error": "model x rejects tools"}));
        let s = w.session();
        assert_eq!(s.meta.status, "error");
        assert_eq!(s.items, vec![Item::Perm { tool: "command_run".into(), target: "".into(), outcome: "always allowed".into() }]);
        assert!(render(&s).contains("- permission: command_run — always allowed\n"));
    }

    /// agent-ux item 2: a typed title is one clean line; it can never name a path
    #[test]
    fn a_renamed_title_is_one_clean_capped_line() {
        assert_eq!(clean_title("  Changed  ").as_deref(), Some("Changed"));
        assert_eq!(clean_title("a\nb\r\nc\td").as_deref(), Some("a b c d"));
        assert_eq!(clean_title("x\u{202e}gpj.md\u{200b}").as_deref(), Some("x gpj.md"), "bidi / zero-width out");
        assert_eq!(clean_title(" \n\t\u{200b} "), None);
        assert_eq!(clean_title(&"é".repeat(500)).unwrap().chars().count(), TITLE_MAX);
        // a traversal-looking title is just text in the frontmatter, round-tripped
        let t = clean_title("../../etc/passwd\n---\nstatus: x").unwrap();
        let mut s = Session::default();
        s.meta.title = t.clone();
        let back = parse(&render(&s));
        assert_eq!(back.meta.title, t);
        assert_eq!(back.meta.status, "", "a title cannot inject a frontmatter key");
    }

    /// agent-ux item 3: the list row counts the messages (user + assistant sections)
    #[test]
    fn the_list_counts_messages() {
        let text = render(&sample());
        let rows = list(vec![("agent/s.md".into(), 1, text)]);
        let n = sample().items.iter().filter(|i| matches!(i, Item::User(_) | Item::Assistant(_))).count();
        assert!(n > 0);
        assert_eq!(rows[0]["messages"], n);
    }

    /// agent-ux items 3 + 4: the writer reports its activity and, once closed (session removed),
    /// writes nothing more — a late event cannot change the transcript
    #[test]
    fn the_writer_tracks_activity_and_a_closed_writer_never_writes() {
        let store = Arc::new(Mem(Mutex::new(Vec::new())));
        let w = Writer::new("agent/z.md".into(), Session::default(), Arc::new(Rec::default()), store.clone(), Arc::new(|| "t".to_string()));
        w.user("hi");
        w.emit("s", json!({"kind": "start"}));
        assert_eq!(w.activity(), "thinking");
        w.emit("s", json!({"kind": "delta", "text": "x"}));
        assert_eq!(w.activity(), "writing");
        w.emit("s", json!({"kind": "tool_call", "id": "1", "name": "note_read", "args": "{}"}));
        assert_eq!(w.activity(), "tool:note_read");
        w.emit("s", json!({"kind": "perm", "nonce": "n"}));
        assert_eq!(w.activity(), "waiting");
        let n = store.0.lock().unwrap().len();
        w.close();
        w.emit("s", json!({"kind": "tool_result", "id": "1", "content": "r"}));
        w.emit("s", json!({"kind": "end", "end": "cancelled"}));
        w.meta(|m| m.title = "late".into());
        assert_eq!(store.0.lock().unwrap().len(), n, "a closed writer wrote");
        assert_eq!(w.activity(), "");
    }
}
