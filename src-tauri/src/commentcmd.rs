// SPDX-License-Identifier: GPL-3.0-or-later
//! Comments (#781) in the app: File recovery behind them, the commands of the window,
//! and the notice to the window when an agent wrote one. What can be done and who may do
//! it is in `comments::api`; the agent's side is mcp/comments.rs.
//!
//! A command always acts as the user: the window is the only one that can call it. The
//! agents have no way here, their channel is `tools/call`.

use crate::{cur_vault, filehist, hist_locate, span_timed, Vault, FILEHIST};
use opensidian_lib::comments::api::{At, Caller, Comments, Error, NoteView, Place, Recovery, Written};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;

/// The switch of the core plugin in .obsidian/core-plugins.json. Our own key, no stock id.
pub const CORE_PLUGIN: &str = "os-comments";

/// Are comments on in this vault? Yes, unless the file says `false`: the rule of the window
/// (ui/plugins/settings.js). Off takes the view and the tools away. What belongs to the files
/// stays as it is: they are hidden, and File recovery keeps the versions they stand on.
pub fn switched_on(root: &Path) -> bool {
    crate::settings::core_switch(root, CORE_PLUGIN, true)
}

/// The File recovery store of the vault at this root.
pub struct FileRecovery<'a>(pub &'a Path);

impl Recovery for FileRecovery<'_> {
    fn keep(&self, rel: &str) -> Option<Vec<u8>> {
        let k = filehist::key(Path::new(rel))?;
        match FILEHIST.with(self.0, &hist_locate, |h| h.snapshot_now(&k, filehist::now_ms()))? {
            Ok(v) => v.map(|(_, bytes)| bytes),
            Err(e) => {
                // the comment is still made; it is found by the text around it then
                eprintln!("[comments] {k:?} is not kept: {e}");
                None
            }
        }
    }

    fn version(&self, rel: &str, sha: &str) -> Option<Vec<u8>> {
        let k = filehist::key(Path::new(rel))?;
        FILEHIST.with(self.0, &hist_locate, |h| h.version_by_hash(&k, sha))?.map(|(_, bytes)| bytes)
    }
}

/// Notes an agent commented on since the watcher last looked.
static TOUCHED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// An agent changed the comments of `note`: the window hears of it with the next watcher
/// tick, together with changes of other programs.
pub fn touched(note: &str) {
    TOUCHED.lock().unwrap_or_else(|e| e.into_inner()).insert(note.to_string());
}

/// `changed` and the notes agents touched, sorted.
pub fn with_touched(mut changed: Vec<String>) -> Vec<String> {
    changed.extend(std::mem::take(&mut *TOUCHED.lock().unwrap_or_else(|e| e.into_inner())));
    changed.sort();
    changed.dedup();
    changed
}

/// Notes an agent wrote since the watcher last looked. The write puts the new text into the
/// index too, so the watcher finds nothing to tell of it.
static WRITTEN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// An agent changed the text of `note`: with the next watcher tick an open editor reads it again.
pub fn written(note: &str) {
    WRITTEN.lock().unwrap_or_else(|e| e.into_inner()).insert(note.to_string());
}

/// Add the notes agents wrote to the `modified` of a tick.
pub fn add_written(modified: &mut Vec<String>) {
    for n in std::mem::take(&mut *WRITTEN.lock().unwrap_or_else(|e| e.into_inner())) {
        if !modified.contains(&n) {
            modified.push(n);
        }
    }
}

/// Run `f` as the user of this window.
pub(crate) fn as_user<R>(v: &Vault, f: impl FnOnce(&Comments<'_>) -> Result<R, Error>) -> Result<R, String> {
    let root = cur_vault(v).ok_or("no vault open")?;
    let r = FileRecovery(&root);
    let c = Comments::new(&root, &v.index, &r, Caller::user());
    f(&c).map_err(|e| e.to_string())
}

/// Off the main thread: finding scopes in a long note, and every write, take time.
/// The span of a command (#696) is taken inside `f`, so it leaves the wait for a thread out.
async fn run<R: Send + 'static>(app: tauri::AppHandle, f: impl FnOnce(&Comments<'_>) -> Result<R, Error> + Send + 'static) -> Result<R, String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let v = app.state::<Vault>();
        as_user(&v, f)
    })
    .await
    .map_err(|e| format!("comments: {e}"))?
}

/// The comments of a note (name without `.md`), found in its current text. Called when a
/// note was opened, was saved, or `comments-changed` names it. Positions that moved are
/// stored on the way.
#[tauri::command]
pub(crate) async fn comments_list(app: tauri::AppHandle, note: String) -> Result<NoteView, String> {
    run(app, move |c| span_timed!("comments_list", c.refresh(&note))).await
}

/// A selection in the editor: UTF-16 positions and the selected text. The note was saved
/// before; if it does not have this text there, the call is refused.
#[derive(Debug, serde::Deserialize)]
pub(crate) struct Selection {
    from: usize,
    to: usize,
    text: String,
}

impl Selection {
    fn place(&self) -> Place<'_> {
        Place::Selection { from: self.from, to: self.to, text: &self.text }
    }
}

/// `selection` None = a comment on the whole note.
#[tauri::command]
pub(crate) async fn comments_add(app: tauri::AppHandle, note: String, selection: Option<Selection>, text: String) -> Result<Written, String> {
    run(app, move |c| span_timed!("comments_add", c.add(&note, None, selection.as_ref().map_or(Place::WholeNote, Selection::place), &text))).await
}

#[tauri::command]
pub(crate) async fn comments_reply(app: tauri::AppHandle, id: String, text: String) -> Result<Written, String> {
    run(app, move |c| span_timed!("comments_reply", c.reply(&id, &text))).await
}

/// Only messages the user wrote.
#[tauri::command]
pub(crate) async fn comments_edit(app: tauri::AppHandle, id: String, text: String) -> Result<(), String> {
    run(app, move |c| span_timed!("comments_edit", c.edit(&id, &text).map(|_| ()))).await
}

/// Resolve the thread of `id`, or open it again.
#[tauri::command]
pub(crate) async fn comments_resolve(app: tauri::AppHandle, id: String, resolved: bool) -> Result<(), String> {
    run(app, move |c| span_timed!("comments_resolve", c.set_resolved(&id, resolved).map(|_| ()))).await
}

/// Delete one message, or with `thread` all of its thread. Returns the ids that are gone.
#[tauri::command]
pub(crate) async fn comments_delete(app: tauri::AppHandle, id: String, thread: bool) -> Result<Vec<String>, String> {
    run(app, move |c| span_timed!("comments_delete", c.delete(&id, thread))).await
}

/// Attach a comment to the passage the user selected.
#[tauri::command]
pub(crate) async fn comments_reattach(app: tauri::AppHandle, id: String, selection: Selection) -> Result<(), String> {
    run(app, move |c| span_timed!("comments_reattach", c.reattach(&id, selection.place()).map(|_| ()))).await
}

/// Names of the notes that have comments. Reads the index only.
#[tauri::command]
pub(crate) async fn comments_notes(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    run(app, move |c| span_timed!("comments_notes", Ok(c.notes()))).await
}

/// A version of a note in File recovery, seen from a comment.
#[derive(Debug, serde::Serialize)]
pub(crate) struct Version {
    /// path of the note as it is now, with `.md`
    path: String,
    seq: u64,
    ts_ms: u64,
    size: u64,
    /// the version the message was written on
    exact: bool,
    /// the passage in this version
    at: Option<At>,
}

/// The version of its note the message `id` was written on, and the passage in it. With
/// `seq` another version of File recovery instead. `null`: that version is not there.
/// Reads the vault and File recovery only.
#[tauri::command]
pub(crate) async fn comments_version(app: tauri::AppHandle, id: String, seq: Option<u64>) -> Result<Option<Version>, String> {
    use tauri::Manager;
    let root = cur_vault(&app.state::<Vault>()).ok_or("no vault open")?;
    run(app, move |c| span_timed!("comments_version", version_of(c, &root, &id, seq))).await
}

pub(crate) fn version_of(c: &Comments<'_>, root: &Path, id: &str, seq: Option<u64>) -> Result<Option<Version>, Error> {
    let (note, sha) = c.stands_on(id)?;
    let path = format!("{note}.md");
    let found = filehist::key(Path::new(&path)).and_then(|k| {
        FILEHIST.with(root, &hist_locate, |h| match seq {
            // only a version of this note, also from before a rename
            Some(n) => h.store.entry(n).filter(|e| h.store.current_path(&e.path, n) == k).cloned().and_then(|e| Some((h.store.read_version(n).ok()?, e))),
            None => h.version_by_hash(&k, sha.as_deref()?).map(|(e, b)| (b, e)),
        })?
    });
    let Some((bytes, e)) = found else { return Ok(None) };
    let at = c.place_in(id, &bytes)?;
    Ok(Some(Version { path, seq: e.seq, ts_ms: e.ts_ms, size: e.size, exact: sha.is_some() && e.sha == sha, at }))
}
