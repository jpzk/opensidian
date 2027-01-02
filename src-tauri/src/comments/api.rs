// SPDX-License-Identifier: GPL-3.0-or-later
//! What can be done with comments. The window and the agent tools call the same
//! functions; there is no other writer.
//!
//! WHO is calling is a [`Caller`], built by the app from the channel the call
//! came in on. It is a part of [`Comments`] and never an argument of a function
//! here, so nothing a model sends can choose it. The rules it decides:
//!
//! - the user may do everything, but changes the text of his own messages only;
//! - an agent may list, read, add and reply, and change the text of messages
//!   with its own `author-id`. It cannot resolve, reopen, delete or attach;
//! - an agent sees only comments on notes that are shared with it. Any other
//!   comment, and one that cannot be read, is "there is no comment" to it.
//!
//! File recovery may be off: comments work without it, they are then found by
//! the text around them. Nothing here writes a note.
//!
//! LOCKS: the index lock is held over "write the file, put it into the index",
//! so the watcher never takes our write for one of another program. File
//! recovery locks itself inside of that (index before history, everywhere).
//! Finding the scopes runs without the index lock.

use super::author::{is_known, Author};
use super::file::{CommentFile, FileError, NewComment, Scope};
use super::folder::Folder;
use super::refresh::{locate_all, new_hints, save_hints};
use super::resolve::{describe, Located};
use super::store::{Store, StoreError};
use super::thread::{self, Kind, Parent};
use super::units::{lf, NoteText};
use super::{clock, pins};
use crate::index::{Index, MAX_NOTE_BYTES};
use crate::vaultfs::Vault;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// File recovery, as far as comments need it. `rel` is the path of a note with
/// its extension (`trips/hut.md`).
pub trait Recovery {
    /// Keep the note as it is on disk now, and return those bytes. `None`: File
    /// recovery is off or does not keep this note.
    fn keep(&self, rel: &str) -> Option<Vec<u8>>;
    /// The version of this note with this content hash, if it is still there.
    fn version(&self, rel: &str, sha: &str) -> Option<Vec<u8>>;
}

/// Is this note (name without `.md`) shared with the agent?
pub type Sees<'a> = &'a dyn Fn(&str) -> bool;

/// Who is calling, from the channel the call came in on.
pub struct Caller<'a> {
    author: Author,
    /// `None` = the user
    sees: Option<Sees<'a>>,
}

impl<'a> Caller<'a> {
    /// The window of this app.
    pub fn user() -> Caller<'a> {
        Caller { author: Author::user(), sees: None }
    }

    /// An agent ([`Author::builtin`] or [`Author::mcp`]) and the notes it may know of.
    pub fn agent(author: Author, sees: Sees<'a>) -> Caller<'a> {
        Caller { author, sees: Some(sees) }
    }

    fn is_user(&self) -> bool {
        self.sees.is_none() && self.author.is_user()
    }

    fn sees(&self, note: &str) -> bool {
        self.is_user() || self.sees.is_some_and(|f| f(note))
    }

    fn wrote(&self, c: &CommentFile) -> bool {
        c.author_id().is_some_and(|a| a == self.author.id())
    }
}

#[derive(Debug)]
pub enum Error {
    /// no such note, or not shared with this agent
    NoNote(String),
    /// no such comment, or on a note not shared with this agent
    Unknown(String),
    /// the text of somebody else's message
    NotYours,
    /// an action only the user has
    UserOnly(&'static str),
    /// the note is not the text the caller looked at
    Changed,
    /// the passage is not in the note
    NotFound,
    /// it is there several times
    Ambiguous(usize),
    /// nothing is selected
    Empty,
    /// a passage of a note that is not UTF-8 text
    NotText,
    /// attaching a reply or a comment on the whole note
    NoPassage,
    Store(StoreError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NoNote(n) => write!(f, "there is no note {n}"),
            Error::Unknown(id) => write!(f, "there is no comment {id}"),
            Error::NotYours => f.write_str("only the author of a message can change its text"),
            Error::UserOnly(what) => write!(f, "only the user can {what} a comment"),
            Error::Changed => f.write_str("the note has changed in the meantime, read it again"),
            Error::NotFound => f.write_str("this text is not in the note"),
            Error::Ambiguous(n) => write!(f, "this text is in the note {n} times, add the text before or after it"),
            Error::Empty => f.write_str("no text is selected"),
            Error::NotText => f.write_str("the note is not UTF-8 text, only a comment on the whole note is possible"),
            Error::NoPassage => f.write_str("this message is not on a passage of the note"),
            Error::Store(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<StoreError> for Error {
    fn from(e: StoreError) -> Self {
        Error::Store(e)
    }
}

impl From<FileError> for Error {
    fn from(e: FileError) -> Self {
        Error::Store(e.into())
    }
}

type R<T> = Result<T, Error>;

/// What a new comment is on.
#[derive(Debug, Clone, Copy)]
pub enum Place<'a> {
    WholeNote,
    /// A selection in the editor (UTF-16 units) and its text. The text must be
    /// there, so a selection in a note that changed is refused.
    Selection { from: usize, to: usize, text: &'a str },
    /// The only place with this text; `before` and `after` (may be empty) stand
    /// right next to it and choose between several.
    Passage { text: &'a str, before: &'a str, after: &'a str },
}

/// Where a scope is in the note as it reads now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct At {
    /// editor positions (UTF-16 units)
    pub from: usize,
    pub to: usize,
    /// first and last line, from 1
    pub first_line: usize,
    pub last_line: usize,
    /// TEXT offsets, for [`NoteView::text`]
    #[serde(skip)]
    pub range: Range<usize>,
}

impl At {
    fn new(t: &NoteText, range: Range<usize>) -> At {
        let (e, (first_line, last_line)) = (t.to_editor(&range), t.lines(&range));
        At { from: e.start, to: e.end, first_line, last_line, range }
    }
}

/// One message. Everything but `mine` and `verified` is what the file says, and
/// anybody who can write to the vault may have written it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    pub id: String,
    /// the message it answers
    pub reply_to: Option<String>,
    pub author: Option<String>,
    pub author_id: Option<String>,
    pub model: Option<String>,
    pub created: Option<String>,
    pub text: String,
    /// content hash (hex) of the note version it was written on
    pub base: Option<String>,
    /// the author is one the app writes itself
    pub verified: bool,
    /// the caller wrote it
    pub mine: bool,
    /// written by a newer version of the app
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Thread {
    /// id of its first message
    pub id: String,
    /// `top`, `missing-parent` or `loop`
    pub kind: &'static str,
    pub resolved: bool,
    /// a comment on the note as a whole
    pub whole_note: bool,
    /// `attached`, `changed`, `orphaned`, `not located yet`; none without a top comment
    pub state: Option<&'static str>,
    pub at: Option<At>,
    /// the original text of the scope
    pub quote: Option<String>,
    /// the first one, then the replies by time
    pub messages: Vec<Message>,
}

/// The comments of one note.
#[derive(Debug, Clone, Serialize)]
pub struct NoteView {
    /// name of the note, without `.md`
    pub note: String,
    /// content hash (hex) of the note text the positions belong to
    pub revision: String,
    /// that text
    #[serde(skip)]
    pub text: NoteText,
    /// comments on the whole note, then by position, then those without one
    pub threads: Vec<Thread>,
}

/// A message that was just written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Written {
    pub id: String,
    /// the note it is on, without `.md`
    pub note: String,
    /// content hash (hex) of the note version it stands on
    pub revision: String,
    pub at: Option<At>,
    /// the same in code points of the file
    #[serde(skip)]
    pub points: Option<Range<usize>>,
}

/// The note on disk, read by a function that writes a message.
struct Now {
    bytes: Vec<u8>,
    sha: String,
    /// `None`: not UTF-8
    text: Option<NoteText>,
}

pub struct Comments<'a> {
    root: &'a Path,
    index: &'a Mutex<Index>,
    recovery: &'a dyn Recovery,
    caller: Caller<'a>,
}

/// Messages by time, but none above the one it answers: an answer of the same
/// second, or from a device whose clock is behind, stands below its question.
fn in_order(mut m: Vec<Message>) -> Vec<Message> {
    m.sort_by(|a, b| (&a.created, &a.id).cmp(&(&b.created, &b.id)));
    let at: BTreeMap<&str, usize> = m.iter().enumerate().map(|(i, m)| (m.id.as_str(), i)).collect();
    let (mut below, mut ready) = (vec![Vec::new(); m.len()], BTreeSet::new());
    for (i, x) in m.iter().enumerate() {
        match x.reply_to.as_deref().and_then(|p| at.get(p)) {
            Some(&p) => below[p].push(i),
            None => _ = ready.insert(i),
        }
    }
    let mut order = Vec::with_capacity(m.len());
    while let Some(i) = ready.pop_first() {
        order.push(i);
        ready.extend(below[i].iter().copied());
    }
    let mut m: Vec<Option<Message>> = m.into_iter().map(Some).collect();
    let mut out: Vec<Message> = order.into_iter().filter_map(|i| m[i].take()).collect();
    out.extend(m.into_iter().flatten()); // a circle without a way in: shown all the same
    out
}

impl<'a> Comments<'a> {
    pub fn new(root: &'a Path, index: &'a Mutex<Index>, recovery: &'a dyn Recovery, caller: Caller<'a>) -> Comments<'a> {
        Comments { root, index, recovery, caller }
    }

    // ---- reading ----

    /// The comments on `note` (name without `.md`). Writes nothing.
    pub fn list(&self, note: &str) -> R<NoteView> {
        Ok(self.look(note)?.0)
    }

    /// The thread `id` is in (the id of any of its messages), with its note.
    pub fn thread(&self, id: &str) -> R<(NoteView, Thread)> {
        let store = self.store();
        let ix = self.lock();
        let note = self.open(&ix, &store, id)?.1;
        drop(ix);
        // only the user gets here with a comment whose note is gone
        let mut v = self.list(&note.ok_or_else(|| Error::NoNote("of this comment".into()))?)?;
        let i = v.threads.iter().position(|t| t.messages.iter().any(|m| m.id == id)).ok_or_else(|| unknown(id))?;
        let t = v.threads.swap_remove(i);
        Ok((v, t))
    }

    /// Notes with comments (names without `.md`), sorted. The window asks this once
    /// after the start, so that notes without comments cost it nothing later.
    pub fn notes(&self) -> Vec<String> {
        let ix = self.lock();
        let mut v: Vec<String> = ix.comments().notes().filter(|n| ix.content(n).is_some() && self.caller.sees(n)).map(str::to_string).collect();
        v.sort();
        v
    }

    /// The note the message `id` is on, and the content hash (hex) of the version of
    /// it the message was written on.
    pub fn stands_on(&self, id: &str) -> R<(String, Option<String>)> {
        let ix = self.lock();
        let (c, note) = self.open(&ix, &self.store(), id)?;
        let note = note.ok_or_else(|| Error::NoNote("of this comment".into()))?;
        Ok((note, c.base().as_deref().and_then(pins::sha_of).map(str::to_string)))
    }

    /// The passage of the thread `id` is in, in `old`, an other version of its note.
    /// `None`: a comment on the whole note, or not found there.
    pub fn place_in(&self, id: &str, old: &[u8]) -> R<Option<At>> {
        let store = self.store();
        let (top, note) = {
            let ix = self.lock();
            let root = self.family(&ix, id)?.0;
            let found = self.open(&ix, &store, &root)?;
            found
        };
        let (Some(text), Some(note), true) = (NoteText::from_bytes(old), note, top.scope().is_some()) else { return Ok(None) };
        let rel = format!("{note}.md");
        let found = locate_all(&text, [&top], &mut |base| self.recovery.version(&rel, pins::sha_of(base)?));
        Ok(found.into_iter().next().and_then(|l| l.range).map(|r| At::new(&text, r)))
    }

    /// [`Comments::list`] and the background pass in one: hints that are out of
    /// date are stored. For the window, when a note was opened, saved or changed
    /// from outside; an agent only gets the list. Hints of comments that were not
    /// found, or were changed meanwhile, stay as they are.
    pub fn refresh(&self, note: &str) -> R<NoteView> {
        let (view, files, found) = self.look(note)?;
        if !self.caller.is_user() {
            return Ok(view);
        }
        let store = self.store();
        for (id, at) in &found {
            let c = &files[id];
            if new_hints(&view.text, c, at).is_none() {
                continue;
            }
            // locked for one file at a time, so that a save does not wait for all of them
            let mut ix = self.lock();
            if ix.content(note).map(sha_hex) != Some(view.revision.clone()) {
                break; // saved again: the next pass has the newer text
            }
            for (id, r) in save_hints(&store, &view.text, [(id.as_str(), c, at)]) {
                match r {
                    Ok(true) => put(&mut ix, &store, &id),
                    Ok(false) => {}
                    Err(e) => eprintln!("[comments] the position of {id} is not stored: {e}"),
                }
            }
        }
        Ok(view)
    }

    #[allow(clippy::type_complexity)]
    fn look(&self, note: &str) -> R<(NoteView, BTreeMap<String, CommentFile>, Vec<(String, Located)>)> {
        let folder = Folder::load(self.root);
        let (content, texts) = {
            let ix = self.lock();
            let content = ix.content(note).filter(|_| self.caller.sees(note)).ok_or_else(|| no_note(note))?.to_string();
            let texts: Vec<_> = ix
                .comments_on(note)
                .into_iter()
                .filter_map(|n| Some((folder.id_of(&format!("{n}.md"))?.to_string(), ix.comments().text(&n)?.clone())))
                .collect();
            (content, texts)
        };
        let files: BTreeMap<String, CommentFile> =
            texts.into_iter().filter_map(|(id, t)| Some((id, CommentFile::parse(t.as_bytes()).ok()?))).collect();
        let text = NoteText::new(&content);
        let threads = thread::threads(&files.iter().map(|(id, c)| (id.clone(), Parent::of(c))).collect());
        let tops: Vec<&str> = threads.iter().filter(|t| t.kind == Kind::Top).map(|t| t.root.as_str()).collect();
        let rel = format!("{note}.md");
        let found = locate_all(&text, tops.iter().map(|id| &files[*id]), &mut |base| self.recovery.version(&rel, pins::sha_of(base)?));
        let found: Vec<_> = tops.iter().map(|id| id.to_string()).zip(found).collect();
        let mut at = found.iter().map(|(id, l)| (id.as_str(), l)).collect::<BTreeMap<_, _>>();
        let mut threads: Vec<Thread> = threads
            .iter()
            .map(|t| {
                let c = &files[&t.root];
                let l = at.remove(t.root.as_str());
                let whole_note = t.kind == Kind::Top && c.scope().is_none();
                let rest = in_order(t.replies.iter().map(|id| self.message(id, &files[id])).collect());
                Thread {
                    id: t.root.clone(),
                    kind: match t.kind {
                        Kind::Top => "top",
                        Kind::MissingParent => "missing-parent",
                        Kind::Loop => "loop",
                    },
                    resolved: c.resolved(),
                    whole_note,
                    state: l.map(|l| l.state.word()),
                    at: l.filter(|_| !whole_note).and_then(|l| l.range.clone()).map(|r| At::new(&text, r)),
                    quote: c.quote(),
                    messages: std::iter::once(self.message(&t.root, c)).chain(rest).collect(),
                }
            })
            .collect();
        threads.sort_by_cached_key(|t| {
            let place = match &t.at {
                _ if t.whole_note => (0, 0),
                Some(a) => (1, a.from),
                None => (2, 0),
            };
            (place, t.messages[0].created.clone(), t.id.clone())
        });
        Ok((NoteView { note: note.to_string(), revision: sha_hex(&content), text, threads }, files, found))
    }

    fn message(&self, id: &str, c: &CommentFile) -> Message {
        let author_id = c.author_id();
        Message {
            id: id.to_string(),
            reply_to: c.reply_to(),
            author: c.author(),
            verified: is_known(author_id.as_deref()),
            author_id,
            model: c.model(),
            created: c.created(),
            text: c.text(),
            base: c.base().as_deref().and_then(pins::sha_of).map(str::to_string),
            mine: self.caller.wrote(c),
            read_only: c.read_only(),
        }
    }

    // ---- writing ----

    /// A new comment on `note` (name without `.md`). `revision`: the content hash
    /// of the note text the caller looked at; another text is refused.
    pub fn add(&self, note: &str, revision: Option<&str>, place: Place<'_>, text: &str) -> R<Written> {
        let mut ix = self.lock();
        if !self.caller.sees(note) || ix.content(note).is_none() {
            return Err(no_note(note));
        }
        let now = self.note_now(note)?;
        if revision.is_some_and(|r| !same_hash(r, &now.sha)) {
            return Err(Error::Changed);
        }
        let scope = now.scope(place)?;
        self.write(&mut ix, note, None, &now, scope, text)
    }

    /// Answer the message `id`: a top comment, a reply, one of an agent or the user.
    pub fn reply(&self, id: &str, text: &str) -> R<Written> {
        let mut ix = self.lock();
        let note = self.open(&ix, &self.store(), id)?.1.ok_or_else(|| Error::NoNote("of this comment".into()))?;
        let now = self.note_now(&note)?;
        self.write(&mut ix, &note, Some(id), &now, None, text)
    }

    /// Everything is checked before the first byte is written: a refused call
    /// leaves no file and no version behind.
    fn write(&self, ix: &mut Index, note: &str, reply_to: Option<&str>, now: &Now, scope: Option<(Scope, String, Range<usize>)>, text: &str) -> R<Written> {
        let c = CommentFile::new(&NewComment {
            note: &format!("{note}.md"),
            reply_to,
            author: &self.caller.author,
            created: &clock::local_now(),
            base: &pins::base_of(&now.sha),
            scope: scope.as_ref().map(|(s, _, _)| s),
            quote: scope.as_ref().map_or("", |(_, q, _)| q),
            text,
        })?;
        self.keep(note, now)?;
        let store = self.store();
        let id = store.create(&c, &|id| ix.id_taken(id))?;
        put(ix, &store, &id);
        let (at, points) = scope.zip(now.text.as_ref()).map(|((_, _, r), t)| (At::new(t, r.clone()), t.code_points(&r))).unzip();
        Ok(Written { id, note: note.to_string(), revision: now.sha.clone(), at, points })
    }

    /// Change the text of one's own message. Returns the note it is on.
    pub fn edit(&self, id: &str, text: &str) -> R<Option<String>> {
        let mut ix = self.lock();
        self.change(&mut ix, id, &mut |c| {
            if !self.caller.wrote(c) {
                return Err(Error::NotYours);
            }
            Ok(c.set_text(text)?)
        })
    }

    /// Resolve or reopen the thread `id` is in. Returns the note it is on.
    pub fn set_resolved(&self, id: &str, on: bool) -> R<Option<String>> {
        self.user_only(if on { "resolve" } else { "reopen" })?;
        let mut ix = self.lock();
        let root = self.family(&ix, id)?.0;
        self.change(&mut ix, &root, &mut |c| Ok(c.set_resolved(on)?))
    }

    /// Attach a comment to another passage of its note. Its quote stays the
    /// original text. Returns the note.
    pub fn reattach(&self, id: &str, place: Place<'_>) -> R<Option<String>> {
        self.user_only("attach")?;
        let mut ix = self.lock();
        let (c, note) = self.open(&ix, &self.store(), id)?;
        let note = note.ok_or_else(|| Error::NoNote("of this comment".into()))?;
        // without a scope the body has no quote: a `>` in it would turn into one
        if c.scope().is_none() {
            return Err(Error::NoPassage);
        }
        let now = self.note_now(&note)?;
        let (scope, _, _) = now.scope(place)?.ok_or(Error::NoPassage)?;
        self.keep(&note, &now)?;
        self.change(&mut ix, id, &mut |c| {
            if c.scope().is_none() {
                return Err(Error::NoPassage);
            }
            Ok(c.reattach(&pins::base_of(&now.sha), &scope)?)
        })
    }

    /// Delete the message `id`, or with `thread` everything in its thread. Replies
    /// to a deleted message stay. Returns the ids that are gone.
    pub fn delete(&self, id: &str, thread: bool) -> R<Vec<String>> {
        self.user_only("delete")?;
        let mut ix = self.lock();
        let store = self.store();
        let ids = if thread {
            // the first message last: if this stops half way, the rest is still a thread
            let (root, mut ids) = self.family(&ix, id)?;
            ids.push(root);
            ids
        } else {
            vec![id.to_string()]
        };
        for id in &ids {
            match store.remove(id) {
                // gone already is what was asked for, if it is one of many
                Err(StoreError::Unknown(_)) if thread => {}
                Err(StoreError::Unknown(_) | StoreError::BadId) => return Err(unknown(id)),
                r => r?,
            }
            ix.remove(&name_of(&store, id));
        }
        Ok(ids)
    }

    // ---- parts ----

    fn lock(&self) -> MutexGuard<'_, Index> {
        self.index.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn store(&self) -> Store {
        Store::new(self.root, Folder::load(self.root))
    }

    fn user_only(&self, what: &'static str) -> R<()> {
        if self.caller.is_user() { Ok(()) } else { Err(Error::UserOnly(what)) }
    }

    /// The comment `id` as it is on disk now, and its note.
    fn open(&self, ix: &Index, store: &Store, id: &str) -> R<(CommentFile, Option<String>)> {
        let c = match store.read(id) {
            Ok(c) => c,
            Err(StoreError::Unknown(_) | StoreError::BadId) => return Err(unknown(id)),
            // whose note it is on is not known, so an agent is not told that it is there
            Err(_) if !self.caller.is_user() => return Err(unknown(id)),
            Err(e) => return Err(e.into()),
        };
        let note = self.note_of(ix, &c, id)?;
        Ok((c, note))
    }

    /// The note `c` is on, if it is there. Refused for an agent that does not see it.
    fn note_of(&self, ix: &Index, c: &CommentFile, id: &str) -> R<Option<String>> {
        let note = c.note_paths().iter().filter_map(|p| p.strip_suffix(".md")).find(|n| ix.content(n).is_some()).map(str::to_string);
        if self.caller.is_user() || note.as_deref().is_some_and(|n| self.caller.sees(n)) {
            Ok(note)
        } else {
            Err(unknown(id))
        }
    }

    /// First message and the other messages of the thread `id` is in.
    fn family(&self, ix: &Index, id: &str) -> R<(String, Vec<String>)> {
        let store = self.store();
        let (c, note) = self.open(ix, &store, id)?;
        let mut msgs: BTreeMap<String, Parent> = note
            .map(|n| ix.comments_on(&n))
            .unwrap_or_default()
            .iter()
            .filter_map(|n| {
                let c = CommentFile::parse(ix.comments().text(n)?.as_bytes()).ok()?;
                Some((store.folder().id_of(&format!("{n}.md"))?.to_string(), Parent::of(&c)))
            })
            .collect();
        msgs.insert(id.to_string(), Parent::of(&c));
        let t = thread::threads(&msgs).into_iter().find(|t| t.root == id || t.replies.iter().any(|r| r == id)).ok_or_else(|| unknown(id))?;
        Ok((t.root, t.replies))
    }

    /// Change one file. `f` decides on the content read right before the write,
    /// not on the index, which may be a moment behind.
    fn change(&self, ix: &mut Index, id: &str, f: &mut dyn FnMut(&mut CommentFile) -> R<()>) -> R<Option<String>> {
        let store = self.store();
        let mut note = self.open(ix, &store, id)?.1;
        let mut no = None;
        let done = store.change(id, |c| match self.note_of(ix, c, id).and_then(|n| f(c).map(|()| n)) {
            Ok(n) => {
                note = n;
                Ok(())
            }
            Err(Error::Store(e)) => Err(e),
            Err(e) => {
                no = Some(e);
                Err(StoreError::Refused)
            }
        });
        if let Some(e) = no {
            return Err(e);
        }
        if done? {
            put(ix, &store, id);
        }
        Ok(note)
    }

    fn note_now(&self, note: &str) -> R<Now> {
        let rel = PathBuf::from(format!("{note}.md"));
        let bytes = Vault::open(self.root).and_then(|v| v.read(&rel, MAX_NOTE_BYTES)).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => no_note(note),
            _ => Error::Store(StoreError::Io(e)),
        })?;
        Ok(Now { sha: hex(&bytes), text: NoteText::from_bytes(&bytes), bytes })
    }

    /// Have File recovery keep the text the message stands on.
    fn keep(&self, note: &str, now: &Now) -> R<()> {
        match self.recovery.keep(&format!("{note}.md")) {
            // another program wrote the note since it was read
            Some(b) if b != now.bytes => Err(Error::Changed),
            _ => Ok(()),
        }
    }
}

impl Now {
    /// Hints, original text and position of `place`. `None` = the whole note.
    fn scope(&self, place: Place<'_>) -> R<Option<(Scope, String, Range<usize>)>> {
        if matches!(place, Place::WholeNote) {
            return Ok(None);
        }
        let t = self.text.as_ref().ok_or(Error::NotText)?;
        let r = match place {
            Place::WholeNote => return Ok(None),
            Place::Selection { from, to, text } => {
                if from == to {
                    return Err(Error::Empty);
                }
                let r = t.from_editor(&(from..to)).ok_or(Error::Changed)?;
                if t.text()[r.clone()] != lf(text) {
                    return Err(Error::Changed);
                }
                r
            }
            Place::Passage { text, before, after } => only_match(t.text(), &lf(text), &lf(before), &lf(after))?,
        };
        let (s, quote) = describe(t, &r).ok_or(Error::Empty)?;
        Ok(Some((s, quote, t.widen(&r))))
    }
}

/// The one place of `p` in `t`, with `before` and `after` right next to it.
fn only_match(t: &str, p: &str, before: &str, after: &str) -> R<Range<usize>> {
    let step = p.chars().next().ok_or(Error::Empty)?.len_utf8();
    let (mut from, mut hit, mut n) = (0, None, 0);
    while let Some(i) = t.get(from..).and_then(|s| s.find(p)) {
        let r = from + i..from + i + p.len();
        // copies that overlap count as two
        from = r.start + step;
        if t[..r.start].ends_with(before) && t[r.end..].starts_with(after) {
            n += 1;
            hit = hit.or(Some(r));
        }
    }
    match (hit, n) {
        (Some(r), 1) => Ok(r),
        (None, _) => Err(Error::NotFound),
        (_, n) => Err(Error::Ambiguous(n)),
    }
}

/// Our own write goes into the index under the lock it was made with. If the
/// file cannot be read back, the watcher finds it.
fn put(ix: &mut Index, store: &Store, id: &str) {
    if let Ok(t) = store.text(id) {
        ix.upsert(&name_of(store, id), &t);
    }
}

/// Name in the index: the path without `.md`.
fn name_of(store: &Store, id: &str) -> String {
    format!("{}/{id}", store.folder().as_str())
}

fn hex(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|b| format!("{b:02x}")).collect()
}

fn sha_hex(s: &str) -> String {
    hex(s.as_bytes())
}

/// Hashes are written as hex, or with the `sha256:` of the `base` property.
fn same_hash(a: &str, sha: &str) -> bool {
    let a = a.trim();
    a.strip_prefix("sha256:").unwrap_or(a).eq_ignore_ascii_case(sha)
}

/// What the caller typed, cut to a length that fits a message.
fn shown(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(200).collect()
}

fn unknown(id: &str) -> Error {
    Error::Unknown(shown(id))
}

fn no_note(n: &str) -> Error {
    Error::NoNote(shown(n))
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod tests;
