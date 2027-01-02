// SPDX-License-Identifier: GPL-3.0-or-later
//! What agents changed in a note for a comment (#781): the list for its thread, the diff and
//! the revert. All of it is read from File recovery, where the write left its link
//! (`history::MadeFor`): local to this device, and nothing a comment file could claim.
//!
//! Only the window calls these commands. An agent has no way to revert.

use crate::history::{Entry, MadeFor};
use crate::{cur_vault, filehist, hist_locate, Vault, FILEHIST};
use serde::Serialize;
use std::path::Path;

/// edits of one note the window gets, the newest ones
const EDITS_MAX: usize = 200;
/// characters around a changed passage that have to be there for a revert: first many, then, after
/// another change close by, few. Either way the passage must be there exactly once
const AROUND: [usize; 2] = [32, 8];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Edit {
    /// its version in File recovery
    seq: u64,
    ts_ms: u64,
    /// the message it was made for
    comment: String,
    /// name of the agent
    agent: String,
    /// `applied`: it can be reverted; `reverted`: the passage reads as before it; `changed`: neither
    /// fits the note any more; `gone`: File recovery no longer has both versions
    state: &'static str,
}

/// The passage that differs: what is the same before and after it, and its two texts.
struct Hunk<'a> {
    left: &'a str,
    old: &'a str,
    new: &'a str,
    right: &'a str,
}

fn hunk<'a>(before: &'a str, after: &'a str, around: usize) -> Hunk<'a> {
    let p: usize = before.chars().zip(after.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    let (b, a) = (&before[p..], &after[p..]);
    let s: usize = b.chars().rev().zip(a.chars().rev()).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum();
    let (left, right) = (&before[..p], &b[b.len() - s..]);
    let l = left.char_indices().rev().nth(around - 1).map_or(0, |(i, _)| i);
    let r = right.char_indices().nth(around).map_or(right.len(), |(i, _)| i);
    Hunk { left: &left[l..], old: &b[..b.len() - s], new: &a[..a.len() - s], right: &right[..r] }
}

/// Where `what` is in `text`, if exactly once.
fn only(text: &str, what: &str) -> Option<usize> {
    let i = text.find(what).filter(|_| !what.is_empty())?;
    let next = i + what.chars().next().map_or(1, char::len_utf8);
    (!text[next..].contains(what)).then_some(i)
}

/// `now` without the change from `before` to `after`. What was written elsewhere since stays.
/// `None` if the changed passage and the text around it are not there exactly once.
fn undone(before: &str, after: &str, now: &str) -> Option<String> {
    if now == after {
        return Some(before.to_string());
    }
    AROUND.iter().find_map(|n| {
        let h = hunk(before, after, *n);
        let what = format!("{}{}{}", h.left, h.new, h.right);
        let i = only(now, &what)?;
        Some(format!("{}{}{}{}{}", &now[..i], h.left, h.old, h.right, &now[i + what.len()..]))
    })
}

fn state_of(before: &str, after: &str, now: &str) -> &'static str {
    if now == before {
        return "reverted";
    }
    if undone(before, after, now).is_some() {
        return "applied";
    }
    let there = AROUND.iter().any(|n| {
        let h = hunk(before, after, *n);
        only(now, &format!("{}{}{}", h.left, h.old, h.right)).is_some()
    });
    if there { "reverted" } else { "changed" }
}

/// The text before and after the edit `e`, if both are still kept.
fn texts(h: &filehist::Hist, e: &Entry, m: &MadeFor) -> Option<(String, String)> {
    let old = h.store.record_of(&e.path, &m.before)?.seq;
    let read = |seq| h.store.read_version(seq).ok().and_then(|b| String::from_utf8(b).ok());
    Some((read(old)?, read(e.seq)?))
}

/// The edits made for comments on `note` (name without `.md`) whose text is `now`, oldest first.
pub(crate) fn edits_of(root: &Path, note: &str, now: &str) -> Vec<Edit> {
    let Some(k) = filehist::key(Path::new(&format!("{note}.md"))) else { return Vec::new() };
    FILEHIST
        .with(root, &hist_locate, |h| {
            let made = h.store.entries().iter().rev().filter_map(|e| Some((e, e.made_for.as_ref()?)));
            let mut v: Vec<Edit> = made
                .filter(|(e, _)| h.store.current_path(&e.path, e.seq) == k)
                .take(EDITS_MAX)
                .map(|(e, m)| Edit {
                    seq: e.seq,
                    ts_ms: e.ts_ms,
                    comment: m.comment.clone(),
                    agent: e.by.as_deref().unwrap_or("").trim_start_matches("agent:").to_string(),
                    state: texts(h, e, m).map_or("gone", |(b, a)| state_of(&b, &a, now)),
                })
                .collect();
            v.reverse();
            v
        })
        .unwrap_or_default()
}

/// The edit `seq`: path of its note now, the text before and the text after it.
fn edit(root: &Path, seq: u64) -> Result<(String, String, String), String> {
    FILEHIST
        .with(root, &hist_locate, |h| {
            let e = h.store.entry(seq).ok_or("this edit is no longer in File recovery")?;
            let m = e.made_for.as_ref().ok_or("this version was not made for a comment")?;
            let (before, after) = texts(h, e, m).ok_or("this edit is no longer in File recovery")?;
            Ok((h.store.current_path(&e.path, seq), before, after))
        })
        .ok_or("File recovery is off")?
}

pub(crate) fn diff(root: &Path, seq: u64) -> Result<Vec<filehist::DiffLine>, String> {
    let (_, before, after) = edit(root, seq)?;
    Ok(filehist::line_diff(&before, &after))
}

/// Take the edit `seq` out of its note again. Returns the note's name. The text it replaces is
/// kept first; without that nothing is written.
pub(crate) fn revert(root: &Path, index: &std::sync::Mutex<crate::index::Index>, seq: u64) -> Result<String, String> {
    let mut ix = index.lock().unwrap_or_else(|e| e.into_inner()); // lock order: index, then File recovery
    let (path, before, after) = edit(root, seq)?;
    let note = path.strip_suffix(".md").filter(|n| ix.content(n).is_some()).ok_or("the note of this edit is not there any more")?.to_string();
    let rel = crate::note_rel(&note).ok_or("not a note")?;
    let now = crate::read_capped_in(root, &rel).ok_or("the note cannot be read")?;
    let text = undone(&before, &after, &now).ok_or("the passage was changed after this edit")?;
    let keep = || {
        FILEHIST.with(root, &hist_locate, |h| h.snapshot_now(&path, filehist::now_ms())).and_then(Result::ok).flatten().ok_or("File recovery could not keep the note")
    };
    keep()?;
    crate::write_note_in(root, &mut ix, &note, &text)?;
    let _ = keep(); // the reverted text is a version of its own; the revert is done without it too
    Ok(note)
}

async fn bg<R: Send + 'static>(f: impl FnOnce() -> Result<R, String> + Send + 'static) -> Result<R, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| format!("comments: {e}"))?
}

/* The edits agents made for comments on `note`.
   gate: vault-confined read of File recovery of this window's vault. */
#[tauri::command]
pub(crate) async fn comments_edits(v: tauri::State<'_, Vault>, note: String) -> Result<Vec<Edit>, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let Some(now) = v.index.lock().unwrap_or_else(|e| e.into_inner()).content(&note).map(|t| t.to_string()) else { return Ok(Vec::new()) };
    bg(move || Ok(crate::span_timed!("comments_edits", edits_of(&root, &note, &now)))).await
}

/* gate: vault-confined read; only a version an agent wrote for a comment. */
#[tauri::command]
pub(crate) async fn comments_edit_diff(v: tauri::State<'_, Vault>, seq: u64) -> Result<Vec<filehist::DiffLine>, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    bg(move || crate::span_timed!("comments_edit_diff", diff(&root, seq))).await
}

/* gate: vault-confined write, asked for by a click of the user; `seq` must name an agent's edit for a
   comment, the note is the one of that edit, and the text comes from File recovery, never from the page. */
#[tauri::command]
pub(crate) async fn comments_edit_revert(app: tauri::AppHandle, seq: u64) -> Result<(), String> {
    use tauri::{Emitter as _, Manager as _};
    bg(move || {
        let v = app.state::<Vault>();
        let root = cur_vault(&v).ok_or("no vault open")?;
        let note = crate::span_timed!("comments_edit_revert", revert(&root, &v.index, seq))?;
        // own write, invisible to the watcher: an open tab reads the note again
        let _ = app.emit("vault-changed", &crate::watcher::Change { modified: vec![note], ..Default::default() });
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "The trail is closed in winter. The hut opens in May.\n";
    const B: &str = "The trail is closed in winter. The hut opens in June.\n";

    #[test]
    fn comment_edit_is_undone_and_later_text_elsewhere_stays() {
        assert_eq!(undone(A, B, B).as_deref(), Some(A));
        let now = format!("# Hut\n\n{B}\nBring water.\n");
        // the left context reaches back into the sentence, the right one to the end of the note then
        assert_eq!(undone(A, B, &now), Some(format!("# Hut\n\n{A}\nBring water.\n")));
        assert_eq!(state_of(A, B, &now), "applied");
    }

    #[test]
    fn comment_edit_is_not_undone_where_it_does_not_fit_exactly_once() {
        for now in [B.replace("June", "July"), format!("{B}{B}"), String::new()] {
            assert_eq!(undone(A, B, &now), None, "{now:?}");
            assert_eq!(state_of(A, B, &now), "changed", "{now:?}");
        }
        assert_eq!(state_of(A, B, A), "reverted");
        assert_eq!(state_of(A, B, &format!("{A}\nmore\n")), "reverted");
    }

    #[test]
    fn comment_edit_undo_of_inserts_deletes_and_other_scripts() {
        for (b, a) in [("", "new\n"), ("old\n", ""), ("a b", "a x b"), ("a x b", "a b"), ("Grüße 😀 da", "Grüße 😃 da"), ("aaa", "aaaa"), ("日本", "日木")] {
            assert_eq!(undone(b, a, a).as_deref(), Some(b), "{b:?} {a:?}");
        }
        // two characters with a common first or last byte are not cut
        let h = hunk("x😀y", "x😃y", 8);
        assert_eq!((h.left, h.old, h.new, h.right), ("x", "😀", "😃", "y"));
        assert_eq!(undone("one two", "one 2", "zero. one 2. three").as_deref(), Some("zero. one two. three"));
    }

    #[test]
    fn comment_edit_commands_are_registered_and_no_agent_tool() {
        let main = include_str!("main.rs");
        let list = &main[main.find("generate_handler![").unwrap()..];
        for c in ["comments_edits", "comments_edit_diff", "comments_edit_revert"] {
            assert!(list.contains(&format!("commentedit::{c}")), "{c}");
            assert!(opensidian_mcp_core::policy::tool_spec(c).is_none());
        }
    }
}
