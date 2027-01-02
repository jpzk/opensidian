// SPDX-License-Identifier: GPL-3.0-or-later
//! The comment tools (#781): `comment_list`, `comment_read`, `note_comment`,
//! `comment_reply` and `comment_edit`.
//!
//! They run on the comment functions of the [`Host`], which are the ones the
//! app's window uses. The author of a message is not an argument anywhere here:
//! the host knows which connection it serves. There is no function to resolve,
//! reopen, delete or attach a comment, so no tool can offer it.
//!
//! What a comment says was written by the user, another agent or another
//! program. It goes out in a marked data block, like note text.

use serde_json::{json, Map, Value};

use crate::exec::{json_block, require_md, shared_path, Args};
use crate::host::Host;
use crate::paths::VaultPath;
use crate::protocol::{CallCtx, ToolError, ToolOutput};
use crate::tools::NOTE_READ_CAP;

/// Threads per page of `comment_list`.
pub const LIST_PAGE: usize = 50;
/// Characters of the first message `comment_list` shows.
const EXCERPT: usize = 200;

/// May the agent know of this note? The host leaves out every comment on a
/// note this says no to, and answers as if there was none.
pub type Sees<'a> = &'a dyn Fn(&VaultPath) -> bool;

/// The passage a new comment is on. It has to be the only one with this text and
/// these neighbours.
#[derive(Debug, Clone, Copy)]
pub struct Anchor<'a> {
    pub text: &'a str,
    /// text right before and after it, may be empty
    pub before: &'a str,
    pub after: &'a str,
}

/// Where a passage is in the note as it reads now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// code points, as `note_read` counts them (0 in a list)
    pub from: usize,
    pub to: usize,
    /// lines from 1; a list has only these
    pub first_line: usize,
    pub last_line: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Message {
    pub id: String,
    pub reply_to: Option<String>,
    /// `<type>:<id>`, what identities are compared by
    pub author_id: Option<String>,
    pub model: Option<String>,
    pub created: Option<String>,
    pub text: String,
    /// this agent wrote it
    pub mine: bool,
}

#[derive(Debug, Clone)]
pub struct Thread {
    pub note: VaultPath,
    /// content hash of the note text the positions belong to
    pub revision: String,
    pub resolved: bool,
    /// attached, changed, orphaned, not located yet; None without a top comment
    pub state: Option<&'static str>,
    pub whole_note: bool,
    /// its first message is a reply whose parent is not there, or replies in a circle
    pub broken: bool,
    pub at: Option<Span>,
    /// the original text of the passage
    pub quote: Option<String>,
    /// how it reads now; only for one thread, not for a list
    pub now: Option<String>,
    /// the first one, then the replies by time
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone)]
pub struct Written {
    pub id: String,
    pub note: VaultPath,
    pub revision: String,
    pub at: Option<Span>,
}

fn author_type(m: &Message) -> &'static str {
    match m.author_id.as_deref() {
        Some("user:local") => "user",
        Some(s) if s.starts_with("agent:") => "agent",
        // the file names nobody the app knows
        _ => "unverified",
    }
}

fn clip(s: &str, max: usize) -> (String, bool) {
    match s.char_indices().nth(max) {
        Some((i, _)) => (s[..i].to_string(), true),
        None => (s.to_string(), false),
    }
}

/// Fields with a value only: a `null` would not match the output schema.
fn put(m: &mut Map<String, Value>, k: &str, v: Option<impl Into<Value>>) {
    if let Some(v) = v {
        m.insert(k.into(), v.into());
    }
}

/// What a list and a single thread both say.
fn head(t: &Thread) -> Map<String, Value> {
    let first = &t.messages[0];
    let mut m = Map::new();
    m.insert("id".into(), json!(first.id));
    m.insert("status".into(), json!(if t.resolved { "resolved" } else { "open" }));
    put(&mut m, "state", t.state);
    m.insert("whole_note".into(), json!(t.whole_note));
    put(&mut m, "first_line", t.at.map(|a| a.first_line));
    put(&mut m, "last_line", t.at.map(|a| a.last_line));
    if t.broken {
        m.insert("missing_parent".into(), json!(true));
    }
    m
}

fn message(m: &Message) -> Value {
    let mut o = Map::new();
    o.insert("id".into(), json!(m.id));
    put(&mut o, "reply_to", m.reply_to.clone());
    o.insert("author".into(), json!(author_type(m)));
    put(&mut o, "author_id", m.author_id.clone());
    put(&mut o, "model", m.model.clone());
    put(&mut o, "created", m.created.clone());
    o.insert("mine".into(), json!(m.mine));
    o.insert("text".into(), json!(m.text));
    Value::Object(o)
}

fn page_start(a: Args<'_>) -> Result<usize, ToolError> {
    a.str("cursor").map_or(Ok(0), |c| c.parse().map_err(|_| ToolError::Invalid(format!("bad cursor `{c}`"))))
}

/// The note named by `path`, or the one the user has open.
fn note_arg(host: &dyn Host, cx: &CallCtx<'_>, a: Args<'_>) -> Result<VaultPath, ToolError> {
    if let Some(raw) = a.str("path") {
        return shared_path(cx, raw);
    }
    let ws = host.workspace_state();
    let open = ws["active"]["path"].as_str().and_then(|p| VaultPath::parse(p).ok());
    // one that is not shared is not named, so there is nothing to ask the user about either
    open.filter(|p| cx.policy.path_visible(p))
        .ok_or_else(|| ToolError::Invalid("it is not known which note is open; give `path`".into()))
}

pub(crate) fn list(host: &mut dyn Host, cx: &mut CallCtx<'_>, a: Args<'_>) -> Result<ToolOutput, ToolError> {
    let p = note_arg(host, cx, a)?;
    require_md(&p)?;
    let from = page_start(a)?;
    let policy = cx.policy;
    let (hash, threads) = host.comment_list(&p, &|n| policy.path_visible(n))?;
    let wanted: Vec<&Thread> = threads
        .iter()
        .filter(|t| a.str("status").is_none_or(|s| t.resolved == (s == "resolved")))
        .filter(|t| match a.str("author") {
            None => true,
            Some("me") => t.messages[0].mine,
            Some(w) => author_type(&t.messages[0]) == w,
        })
        .collect();
    let comments: Vec<Value> = wanted
        .iter()
        .skip(from)
        .take(LIST_PAGE)
        .map(|t| {
            let first = &t.messages[0];
            let mut m = head(t);
            m.insert("author".into(), json!(author_type(first)));
            put(&mut m, "author_id", first.author_id.clone());
            m.insert("mine".into(), json!(first.mine));
            m.insert("replies".into(), json!(t.messages.len() - 1));
            m.insert("text".into(), json!(clip(&first.text, EXCERPT).0));
            Value::Object(m)
        })
        .collect();
    let mut out = json!({"path": p.as_string(), "content_hash": hash, "total": wanted.len(), "comments": comments});
    if from.saturating_add(LIST_PAGE) < wanted.len() {
        out["next_cursor"] = json!((from + LIST_PAGE).to_string());
    }
    let block = json_block("comments", &out["comments"]);
    Ok(ToolOutput { structured: out, data_block: Some(block), data_field: Some("comments") })
}

pub(crate) fn read(host: &mut dyn Host, cx: &mut CallCtx<'_>, a: Args<'_>) -> Result<ToolOutput, ToolError> {
    let id = a.req_str("id")?;
    let from = page_start(a)?;
    let policy = cx.policy;
    let t = host.comment_read(id, &|n| policy.path_visible(n))?;
    let cap = NOTE_READ_CAP as usize;
    let mut m = head(&t);
    m.insert("path".into(), json!(t.note.as_string()));
    m.insert("content_hash".into(), json!(t.revision));
    put(&mut m, "from", t.at.map(|a| a.from));
    put(&mut m, "to", t.at.map(|a| a.to));
    let mut thread = Map::new();
    for (k, s) in [("quote", &t.quote), ("current_text", &t.now)] {
        if let Some((s, cut)) = s.as_ref().map(|s| clip(s, cap)) {
            thread.insert(k.into(), json!(s));
            if cut {
                thread.insert(format!("{k}_cut"), json!(true));
            }
        }
    }
    let (mut size, mut next) = (0, from);
    let mut messages = Vec::new();
    for x in t.messages.iter().skip(from) {
        size += x.text.chars().count();
        // at least one per page, so that a cursor always moves on
        if !messages.is_empty() && (size > cap || messages.len() >= LIST_PAGE) {
            break;
        }
        messages.push(message(x));
        next += 1;
    }
    thread.insert("messages".into(), json!(messages));
    m.insert("thread".into(), Value::Object(thread));
    m.insert("replies".into(), json!(t.messages.len() - 1));
    if next < t.messages.len() {
        m.insert("next_cursor".into(), json!(next.to_string()));
    }
    let out = Value::Object(m);
    let block = json_block("thread", &out["thread"]);
    Ok(ToolOutput { structured: out, data_block: Some(block), data_field: Some("thread") })
}

fn written(w: Written) -> ToolOutput {
    let mut m = Map::new();
    m.insert("comment_id".into(), json!(w.id));
    m.insert("path".into(), json!(w.note.as_string()));
    m.insert("content_hash".into(), json!(w.revision));
    if let Some(at) = w.at {
        m.insert("from".into(), json!(at.from));
        m.insert("to".into(), json!(at.to));
        m.insert("line".into(), json!(at.first_line));
    }
    Value::Object(m).into()
}

pub(crate) fn add(host: &mut dyn Host, cx: &mut CallCtx<'_>, a: Args<'_>) -> Result<ToolOutput, ToolError> {
    let p = shared_path(cx, a.req_str("path")?)?;
    require_md(&p)?;
    let side = |k: &str| a.str(k).unwrap_or("");
    let anchor = a.str("anchor_text").map(|text| Anchor { text, before: side("before"), after: side("after") });
    if anchor.is_none() && !(side("before").is_empty() && side("after").is_empty()) {
        return Err(ToolError::Invalid("`before` and `after` need `anchor_text`".into()));
    }
    let policy = cx.policy;
    let w = host.comment_add(&p, a.req_str("base_hash")?, anchor.as_ref(), a.req_str("text")?, &|n| policy.path_visible(n))?;
    Ok(written(w))
}

pub(crate) fn reply(host: &mut dyn Host, cx: &mut CallCtx<'_>, a: Args<'_>) -> Result<ToolOutput, ToolError> {
    let policy = cx.policy;
    Ok(written(host.comment_reply(a.req_str("id")?, a.req_str("text")?, &|n| policy.path_visible(n))?))
}

pub(crate) fn edit(host: &mut dyn Host, cx: &mut CallCtx<'_>, a: Args<'_>) -> Result<ToolOutput, ToolError> {
    let policy = cx.policy;
    let (id, text) = (a.req_str("id")?, a.req_str("text")?);
    let note = host.comment_edit(id, text, &|n| policy.path_visible(n))?;
    Ok(json!({"comment_id": id, "path": note.as_string()}).into())
}

/// May an edit of the note `p` be linked to the comment `id`? Only to one on that note which the
/// agent may know of. The id of any other one is an error.
pub(crate) fn made_for(host: &dyn Host, cx: &CallCtx<'_>, id: &str, p: &VaultPath) -> Result<(), ToolError> {
    let policy = cx.policy;
    if policy.comments_off {
        return Err(ToolError::Invalid("comments are switched off in this vault; leave out `comment_id`".into()));
    }
    let on = host.comment_read(id, &|n| policy.path_visible(n))?.note;
    if on != *p {
        return Err(ToolError::Invalid(format!("the comment `{id}` is not on {}; nothing was written", p.as_string())));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: &str, author: Option<&str>, text: &str) -> Message {
        Message { id: id.into(), author_id: author.map(str::to_string), text: text.into(), ..Message::default() }
    }

    #[test]
    fn comment_authors_are_told_by_the_id_not_the_label() {
        for (id, want) in [
            (Some("user:local"), "user"),
            (Some("agent:x"), "agent"),
            (Some("user:bob"), "unverified"),
            (Some("key:1"), "unverified"),
            (None, "unverified"),
        ] {
            assert_eq!(author_type(&msg("c-00000000", id, "t")), want, "{id:?}");
        }
    }

    #[test]
    fn comment_excerpt_cuts_at_a_character() {
        assert_eq!(clip("äöü", 2), ("äö".to_string(), true));
        assert_eq!(clip("äöü", 3), ("äöü".to_string(), false));
    }
}
