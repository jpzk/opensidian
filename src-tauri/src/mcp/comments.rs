// SPDX-License-Identifier: GPL-3.0-or-later
//! The comments (#781) an agent gets through [`AppHost`]: mcp-core's comment functions on
//! top of the same `comments::api` the window uses.
//!
//! WHO writes is `AppHost::who`, set when the connection was admitted (or by the built-in
//! chat). It is never read from a call. The other half of this file keeps comment files
//! away from the general tools: to those a comment file is "not found", wherever it lies.

use super::host::{rel_of, AppHost};
use crate::commentcmd::{touched, FileRecovery};
use opensidian_lib::comments::api::{At, Caller, Comments, Error, NoteView, Place, Thread, Written};
use opensidian_lib::comments::author::Author;
use opensidian_lib::comments::file::is_comment_text;
use opensidian_lib::comments::folder::Folder;
use opensidian_lib::comments::id;
use opensidian_mcp_core::comments::{self as port, Anchor, Sees};
use opensidian_mcp_core::host::HostError;
use opensidian_mcp_core::paths::VaultPath;
use std::ops::Range;

fn refused(e: Error) -> HostError {
    HostError::Refused(e.to_string())
}

/// Index name (without `.md`) -> path.
fn path_of(note: &str) -> Result<VaultPath, HostError> {
    VaultPath::parse(&format!("{note}.md")).map_err(|_| HostError::NotFound(note.to_string()))
}

fn name_of(p: &VaultPath) -> Result<String, HostError> {
    super::host::note_key(p).ok_or_else(|| HostError::NotFound(p.as_string()))
}

/// `points`: where it is in code points of the file, as `note_read` counts them.
fn span(points: Range<usize>, at: &At) -> port::Span {
    port::Span { from: points.start, to: points.end, first_line: at.first_line, last_line: at.last_line }
}

/// `whole`: also the quote, the text the passage has now and its code points (one thread,
/// not a list).
fn thread(v: &NoteView, t: &Thread, whole: bool) -> Result<port::Thread, HostError> {
    Ok(port::Thread {
        note: path_of(&v.note)?,
        revision: v.revision.clone(),
        resolved: t.resolved,
        state: t.state,
        whole_note: t.whole_note,
        broken: t.kind != "top",
        // counting from the start of the note for each of 500 comments would be slow
        at: t.at.as_ref().map(|a| span(if whole { v.text.code_points(&a.range) } else { 0..0 }, a)),
        quote: t.quote.clone().filter(|_| whole),
        now: t.at.as_ref().filter(|_| whole).map(|a| v.text.text()[a.range.clone()].to_string()),
        messages: t
            .messages
            .iter()
            .map(|m| port::Message {
                id: m.id.clone(),
                reply_to: m.reply_to.clone(),
                author_id: m.author_id.clone(),
                model: m.model.clone(),
                created: m.created.clone(),
                text: m.text.clone(),
                mine: m.mine,
            })
            .collect(),
    })
}

impl AppHost {
    /// Run `f` as this connection's agent, which knows of the notes `sees` says yes to.
    fn comments<R>(&self, sees: Sees<'_>, f: impl FnOnce(&Comments<'_>) -> Result<R, Error>) -> Result<R, HostError> {
        let shared = |note: &str| path_of(note).is_ok_and(|p| rel_of(&p).is_ok() && sees(&p));
        let r = FileRecovery(&self.root);
        let c = Comments::new(&self.root, &self.index, &r, Caller::agent(self.who.clone(), &shared));
        f(&c).map_err(refused)
    }

    pub(super) fn comments_of(&self, note: &VaultPath, sees: Sees<'_>) -> Result<(String, Vec<port::Thread>), HostError> {
        let name = name_of(note)?;
        let v = self.comments(sees, |c| c.list(&name))?;
        let list = v.threads.iter().map(|t| thread(&v, t, false)).collect::<Result<_, _>>()?;
        Ok((v.revision, list))
    }

    pub(super) fn comment_thread(&self, id: &str, sees: Sees<'_>) -> Result<port::Thread, HostError> {
        let (v, t) = self.comments(sees, |c| c.thread(id.trim()))?;
        thread(&v, &t, true)
    }

    /// The note the message `id` is on, for this app only: it may be one that is not shared.
    pub(super) fn comment_on(&self, id: &str) -> Option<String> {
        self.comments(&|_| true, |c| c.stands_on(id)).ok().map(|(note, _)| note)
    }

    fn done(&self, w: Written) -> Result<port::Written, HostError> {
        touched(&w.note);
        let at = w.at.as_ref().zip(w.points).map(|(a, p)| span(p, a));
        Ok(port::Written { note: path_of(&w.note)?, id: w.id, revision: w.revision, at })
    }

    pub(super) fn new_comment(&self, note: &VaultPath, base_hash: &str, anchor: Option<&Anchor<'_>>, text: &str, sees: Sees<'_>) -> Result<port::Written, HostError> {
        let name = name_of(note)?;
        let place = anchor.map_or(Place::WholeNote, |a| Place::Passage { text: a.text, before: a.before, after: a.after });
        self.done(self.comments(sees, |c| c.add(&name, Some(base_hash), place, text))?)
    }

    pub(super) fn new_reply(&self, id: &str, text: &str, sees: Sees<'_>) -> Result<port::Written, HostError> {
        self.done(self.comments(sees, |c| c.reply(id.trim(), text))?)
    }

    pub(super) fn new_text(&self, id: &str, text: &str, sees: Sees<'_>) -> Result<VaultPath, HostError> {
        let note = self.comments(sees, |c| c.edit(id.trim(), text))?.ok_or_else(|| HostError::NotFound(id.to_string()))?;
        touched(&note);
        path_of(&note)
    }

    /// Set by the built-in chat: `model` is the one of the request that runs.
    pub fn set_builtin(&mut self, model: Option<&str>) {
        self.who = Author::builtin(model);
    }
}

// ---- comment files are not notes ---------------------------------------------------------

/// Is this the name of a comment file, in any spelling a file system may take for one?
pub fn comment_name(p: &VaultPath) -> bool {
    p.components().last().is_some_and(|leaf| id::names_comment(leaf))
}

/// Is the file at `p` with this text a comment? The rule of the vault index, on every spelling.
pub fn is_comment(p: &VaultPath, text: &str) -> bool {
    comment_name(p) && is_comment_text(text)
}

/// May an agent write `text` as a note to `p`? Not if that is, or would make, a comment
/// file: it could say that the user wrote it.
pub fn may_be_note(folder: &Folder, p: &VaultPath, text: &str) -> Result<(), HostError> {
    if is_comment(p, text) || folder.may_hold(&p.as_string()) {
        return Err(HostError::Refused(format!("{} is a name for comments; use note_comment or comment_reply", p.as_string())));
    }
    Ok(())
}

#[cfg(test)]
#[path = "comments_tests.rs"]
mod tests;
