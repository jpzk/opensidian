// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::comments::resolve::runs_on_this_thread;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

const NOTE: &str = "The trail is closed in winter. The hut opens in May and sleeps twelve. Bring a sleeping bag.\n";
const HUT: (usize, usize) = (31, 51);

/// File recovery in memory: every kept version of every note.
#[derive(Default)]
struct Versions {
    root: PathBuf,
    off: Cell<bool>,
    kept: RefCell<HashMap<(String, String), Vec<u8>>>,
    /// written to the note right before it is kept, as another program would
    meddle: RefCell<Option<String>>,
}

impl Recovery for Versions {
    fn keep(&self, rel: &str) -> Option<Vec<u8>> {
        if let Some(t) = self.meddle.borrow_mut().take() {
            fs::write(self.root.join(rel), t).unwrap();
        }
        if self.off.get() {
            return None;
        }
        let b = fs::read(self.root.join(rel)).ok()?;
        self.kept.borrow_mut().insert((rel.into(), hex(&b)), b.clone());
        Some(b)
    }

    fn version(&self, rel: &str, sha: &str) -> Option<Vec<u8>> {
        if self.off.get() { None } else { self.kept.borrow().get(&(rel.to_string(), sha.to_string())).cloned() }
    }
}

struct T {
    root: PathBuf,
    ix: Mutex<Index>,
    h: Versions,
}

impl Drop for T {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// An agent sees everything but the folder `secret`.
fn shared(note: &str) -> bool {
    !note.starts_with("secret/")
}

impl T {
    fn new() -> T {
        static N: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!("comments-api-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("trips")).unwrap();
        fs::create_dir_all(root.join("secret")).unwrap();
        let t = T { ix: Mutex::new(Index::default()), h: Versions { root: root.clone(), ..Versions::default() }, root };
        t.save("trips/hut", NOTE);
        t.save("secret/plan", NOTE);
        t
    }

    /// The app saves a note.
    fn save(&self, note: &str, text: &str) {
        fs::write(self.root.join(format!("{note}.md")), text).unwrap();
        self.ix.lock().unwrap().upsert(note, text);
    }

    fn user(&self) -> Comments<'_> {
        Comments::new(&self.root, &self.ix, &self.h, Caller::user())
    }

    fn agent(&self, name: &str) -> Comments<'_> {
        Comments::new(&self.root, &self.ix, &self.h, Caller::agent(Author::mcp(name), &shared))
    }

    fn on_hut(&self, c: &Comments<'_>, text: &str) -> String {
        c.add("trips/hut", None, Place::Selection { from: HUT.0, to: HUT.1, text: "The hut opens in May" }, text).unwrap().id
    }

    fn file(&self, id: &str) -> PathBuf {
        self.root.join(Folder::load(&self.root).file(id))
    }

    fn text(&self, id: &str) -> String {
        fs::read_to_string(self.file(id)).unwrap()
    }

    /// Every file of the vault with its bytes.
    fn disk(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(d: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for e in fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(&p, out);
                } else {
                    out.insert(p.clone(), fs::read(&p).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.root, &mut out);
        out
    }

    fn state(&self) -> (Option<&'static str>, Option<(usize, usize)>) {
        let v = self.user().list("trips/hut").unwrap();
        let t = &v.threads[0];
        (t.state, t.at.as_ref().map(|a| (a.from, a.to)))
    }
}

#[test]
fn comments_api_add_reply_and_list() {
    let t = T::new();
    let top = t.on_hut(&t.user(), "Is this right?");
    let whole = t.user().add("trips/hut", None, Place::WholeNote, "Nice note").unwrap();
    let agent = Comments::new(&t.root, &t.ix, &t.h, Caller::agent(Author::builtin(Some("minimax-m2")), &shared));
    let r1 = agent.reply(&top, "No source.").unwrap();
    let r2 = t.user().reply(&r1.id, "Please ask.").unwrap();
    assert_eq!((r2.note.as_str(), r2.revision.clone(), &whole.at), ("trips/hut", hex(NOTE.as_bytes()), &None));

    let v = t.user().list("trips/hut").unwrap();
    assert_eq!(v.threads.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), [&whole.id, &top], "the whole note first");
    let th = &v.threads[1];
    assert_eq!((th.kind, th.resolved, th.state, th.quote.as_deref()), ("top", false, Some("attached"), Some("The hut opens in May")));
    let at = th.at.as_ref().unwrap();
    assert_eq!((at.from, at.to, at.first_line, at.last_line), (HUT.0, HUT.1, 1, 1));
    let who: Vec<_> = th.messages.iter().map(|m| (m.author_id.as_deref().unwrap(), m.mine, m.verified, m.model.as_deref())).collect();
    // the replies were made in the same second or later: only their set is certain
    assert_eq!(who[0], ("user:local", true, true, None));
    assert!(who[1..].contains(&("agent:opensidian", false, true, Some("minimax-m2"))) && who[1..].contains(&("user:local", true, true, None)), "{who:?}");
    // the thread by the id of any message
    for id in [&top, &r1.id, &r2.id] {
        assert_eq!(agent.thread(id).unwrap().1.id, top);
    }
    // the same after a restart: nothing is only in memory
    let fresh = Mutex::new(Index::build(&t.root));
    let again = Comments::new(&t.root, &fresh, &t.h, Caller::user()).list("trips/hut").unwrap();
    assert_eq!(again.threads, v.threads);
}

#[test]
fn comments_api_file_is_the_one_of_the_issue() {
    let t = T::new();
    let id = t.on_hut(&t.user(), "Is this still right for next year?");
    let s = t.text(&id);
    for line in [
        "type: comment\n",
        "v: 1\n",
        "note: \"[[trips/hut]]\"\n",
        "author: user\n",
        "author-id: \"user:local\"\n",
        "status: open\n",
        &format!("base: \"sha256:{}\"\n", hex(NOTE.as_bytes())),
        "base-range: [31, 51]\n",
        "before: \"The trail is closed in winter. \"\n",
        "start: \"The hut opens in May\"\n",
        "end: \"The hut opens in May\"\n",
        "after: \" and sleeps twelve. Bring a slee\"\n",
        "length: 20\n",
        "---\n> The hut opens in May\n\nIs this still right for next year?\n",
    ] {
        assert!(s.contains(line), "{line:?} is not in:\n{s}");
    }
    assert!(!s.contains("model:") && !s.contains("reply-to:"), "{s}");
}

/// Criterion 7.
#[test]
fn comments_api_every_action_leaves_the_note_bytes_unchanged() {
    // CRLF, a BOM, no line end at the end, combined emoji
    let text = "\u{feff}# Hut\r\n\r\nWe 👩\u{200d}👩\u{200d}👧 slept in the hut";
    let t = T::new();
    t.save("trips/hut", text);
    let p = t.root.join("trips/hut.md");
    let before = (fs::read(&p).unwrap(), fs::metadata(&p).unwrap().modified().unwrap());
    let u = t.user();
    // the editor counts UTF-16 units and has \n
    let editor: Vec<u16> = text.replace("\r\n", "\n").encode_utf16().collect();
    let word: Vec<u16> = "hut".encode_utf16().collect();
    let from = editor.windows(3).position(|w| w == word).unwrap();
    let id = u.add("trips/hut", None, Place::Selection { from, to: from + 3, text: "hut" }, "which?").unwrap();
    let points = text.chars().count() - 3;
    assert_eq!(id.points, Some(points..points + 3), "code points of the file, with the \\r");
    let id = id.id;
    let r = t.agent("a").reply(&id, "that one").unwrap().id;
    t.agent("a").edit(&r, "this one").unwrap();
    u.set_resolved(&id, true).unwrap();
    u.set_resolved(&id, false).unwrap();
    u.reattach(&id, Place::Selection { from: 2, to: 5, text: "Hut" }).unwrap_err(); // refused, see below
    u.reattach(&id, Place::Selection { from: 3, to: 6, text: "Hut" }).unwrap();
    u.refresh("trips/hut").unwrap();
    u.delete(&id, true).unwrap();
    assert!((fs::read(&p).unwrap(), fs::metadata(&p).unwrap().modified().unwrap()) == before);
}

#[test]
fn comments_api_a_refused_add_writes_nothing() {
    let t = T::new();
    let before = t.disk();
    let u = t.user();
    let sel = |from, to, text| Place::Selection { from, to, text };
    let pas = |text, before, after| Place::Passage { text, before, after };
    let is = |r: R<Written>, want: &str| {
        let e = r.unwrap_err().to_string();
        assert!(e.contains(want), "{e:?} has no {want:?}");
    };
    is(u.add("trips/hut", None, sel(31, 51, "The hut opens in Mai"), "x"), "has changed");
    is(u.add("trips/hut", None, sel(31, 5000, "The hut"), "x"), "has changed");
    is(u.add("trips/hut", None, sel(31, 31, ""), "x"), "no text is selected");
    is(u.add("trips/hut", None, Place::WholeNote, " \n"), "empty");
    is(u.add("trips/hut", Some(&hex(b"old")), Place::WholeNote, "x"), "has changed");
    is(u.add("trips/hut", None, pas("The cabin", "", ""), "x"), "not in the note");
    is(u.add("trips/hut", None, pas("The ", "", ""), "x"), "2 times");
    is(u.add("trips/hut", None, pas("The hut", "spring. ", ""), "x"), "not in the note");
    is(u.add("trips/hut", None, pas("", "", ""), "x"), "no text");
    is(u.add("trips/none", None, Place::WholeNote, "x"), "no note trips/none");
    is(u.reply("c-00000000", "x"), "no comment c-00000000");
    is(u.reply("../trips/hut", "x"), "no comment");
    is(t.agent("a").add("secret/plan", None, Place::WholeNote, "x"), "no note secret/plan");
    assert!(t.disk() == before && t.h.kept.borrow().is_empty(), "a refused call left a file or a version");
    // both spellings of the hash, and neighbours that choose
    let sha = hex(NOTE.as_bytes());
    let a = u.add("trips/hut", Some(&sha.to_uppercase()), pas("The ", "winter. ", "hut"), "x").unwrap();
    assert_eq!(a.at.map(|a| (a.from, a.to)), Some((31, 35)));
    u.add("trips/hut", Some(&format!("sha256:{sha}")), Place::WholeNote, "x").unwrap();
}

#[test]
fn comments_api_a_note_changed_between_reading_and_keeping_is_refused() {
    let t = T::new();
    *t.h.meddle.borrow_mut() = Some("Something else.\n".into());
    assert!(matches!(t.user().add("trips/hut", None, Place::WholeNote, "x"), Err(Error::Changed)));
    assert!(!t.root.join("comments").exists());
}

/// Criterion 5, what an agent may not do. Each check has a control in the box log: with the
/// check removed this test is red.
#[test]
fn comments_api_agent_cannot_change_messages_of_others() {
    let t = T::new();
    let top = t.on_hut(&t.user(), "mine");
    let other = t.agent("codex").reply(&top, "codex says").unwrap().id;
    let own = t.agent("claude-code").reply(&top, "claude says").unwrap().id;
    let before = t.disk();
    let a = t.agent("claude-code");
    for id in [&top, &other] {
        assert!(matches!(a.edit(id, "changed"), Err(Error::NotYours)), "edited {id}");
    }
    for id in [&top, &other, &own] {
        assert!(matches!(a.set_resolved(id, true), Err(Error::UserOnly("resolve"))), "resolved {id}");
        assert!(matches!(a.set_resolved(id, false), Err(Error::UserOnly("reopen"))), "reopened {id}");
        assert!(matches!(a.delete(id, false), Err(Error::UserOnly("delete"))), "deleted {id}");
        assert!(matches!(a.delete(id, true), Err(Error::UserOnly("delete"))), "deleted the thread of {id}");
        assert!(matches!(a.reattach(id, Place::WholeNote), Err(Error::UserOnly("attach"))), "attached {id}");
    }
    assert!(t.disk() == before);
    // its own message is the one with its author-id
    a.edit(&own, "claude thinks").unwrap();
    assert!(t.text(&own).ends_with("---\nclaude thinks\n"));
    // the user has no way to put words into the mouth of an agent either
    assert!(matches!(t.user().edit(&own, "x"), Err(Error::NotYours)));
    // an agent that is handed the user's name is still an agent
    let fake = Comments::new(&t.root, &t.ix, &t.h, Caller::agent(Author::user(), &shared));
    assert!(matches!(fake.delete(&top, false), Err(Error::UserOnly(_))));
}

/// The file on disk decides, not the index, which may be behind.
#[test]
fn comments_api_the_author_is_read_from_the_file_before_the_write() {
    let t = T::new();
    let id = t.agent("a").add("trips/hut", None, Place::WholeNote, "text").unwrap().id;
    fs::write(t.file(&id), t.text(&id).replace("agent:a", "user:local")).unwrap();
    assert!(matches!(t.agent("a").edit(&id, "x"), Err(Error::NotYours)));
    assert!(t.text(&id).ends_with("---\ntext\n"));
}

#[test]
fn comments_api_agent_does_not_learn_of_comments_on_notes_not_shared() {
    let t = T::new();
    let id = t.user().add("secret/plan", None, Place::WholeNote, "hidden words").unwrap().id;
    let a = t.agent("a");
    // word for word the answer for an id that does not exist
    let same = |r: String| assert_eq!(r, format!("there is no comment {id}"));
    same(a.thread(&id).unwrap_err().to_string());
    same(a.reply(&id, "x").unwrap_err().to_string());
    same(a.edit(&id, "x").unwrap_err().to_string());
    assert_eq!(a.list("secret/plan").unwrap_err().to_string(), "there is no note secret/plan");
    // moved to a shared note by hand, it is there; a damaged file is not told of
    let s = t.text(&id);
    fs::write(t.file(&id), s.replace("secret/plan", "trips/hut")).unwrap();
    a.reply(&id, "now I see it").unwrap();
    fs::write(t.file(&id), s.replace("note: ", "note: [")).unwrap();
    same(a.reply(&id, "x").unwrap_err().to_string());
    // nor one whose note is gone
    fs::write(t.file(&id), s.replace("secret/plan", "secret/gone")).unwrap();
    same(a.reply(&id, "x").unwrap_err().to_string());
}

#[test]
fn comments_api_reply_to_a_comment_elsewhere_does_not_join_the_threads() {
    let t = T::new();
    let hidden = t.user().add("secret/plan", None, Place::WholeNote, "hidden words").unwrap().id;
    let r = t.user().reply(&hidden, "also hidden").unwrap().id;
    // another program put the reply on a shared note
    let s = t.text(&r).replace("secret/plan", "trips/hut");
    fs::write(t.file(&r), &s).unwrap();
    t.ix.lock().unwrap().upsert(&format!("comments/{r}"), &s);
    let v = t.agent("a").list("trips/hut").unwrap();
    assert_eq!((v.threads.len(), v.threads[0].kind, v.threads[0].messages.len()), (1, "missing-parent", 1));
}

/// Criterion 5: no way out of the folder.
#[cfg(unix)]
#[test]
fn comments_api_stays_in_the_folder() {
    let t = T::new();
    let id = t.agent("a").add("trips/hut", None, Place::WholeNote, "x").unwrap().id;
    let before = t.disk();
    for bad in ["../trips/hut", "..", "/etc/passwd", "c-k7m2qx9d.md", "C-K7M2QX9D", "../comments/c-k7m2qx9d", "sub/c-k7m2qx9d", ""] {
        for e in [t.agent("a").edit(bad, "x").unwrap_err(), t.agent("a").reply(bad, "x").unwrap_err(), t.user().delete(bad, false).unwrap_err()] {
            assert!(matches!(e, Error::Unknown(_)), "{bad:?}: {e}");
        }
    }
    assert!(t.disk() == before);
    // the folder becomes a link out of the vault, or to another place in it
    let out = t.root.with_extension("outside");
    let _ = fs::remove_dir_all(&out);
    fs::rename(t.root.join("comments"), &out).unwrap();
    for target in [out.clone(), t.root.join("trips")] {
        std::os::unix::fs::symlink(&target, t.root.join("comments")).unwrap();
        let there = fs::read_dir(&target).unwrap().count();
        t.agent("a").add("trips/hut", None, Place::WholeNote, "x").unwrap_err();
        t.agent("a").edit(&id, "x").unwrap_err();
        t.user().delete(&id, false).unwrap_err();
        assert_eq!(fs::read_dir(&target).unwrap().count(), there, "written through the link");
        fs::remove_file(t.root.join("comments")).unwrap();
    }
    // a comment that is a link to a note
    fs::create_dir(t.root.join("comments")).unwrap();
    std::os::unix::fs::symlink(out.join(format!("{id}.md")), t.file(&id)).unwrap();
    t.agent("a").edit(&id, "x").unwrap_err();
    assert!(fs::read_to_string(out.join(format!("{id}.md"))).unwrap().ends_with("---\nx\n"));
    let _ = fs::remove_dir_all(&out);
}

/// A folder setting that points at notes does not make them comments.
#[test]
fn comments_api_folder_setting_gives_no_way_to_change_notes() {
    let t = T::new();
    fs::create_dir_all(t.root.join(".obsidian")).unwrap();
    fs::write(t.root.join(".obsidian/comments.json"), "{\"folder\": \"trips\"}").unwrap();
    // a normal note with the name of a comment
    t.save("trips/c-k7m2qx9d", "my own note\n");
    let before = t.disk();
    for r in [t.agent("a").edit("c-k7m2qx9d", "x").unwrap_err(), t.agent("a").reply("c-k7m2qx9d", "x").unwrap_err()] {
        assert!(matches!(r, Error::Unknown(_)), "{r}");
    }
    t.user().edit("c-k7m2qx9d", "x").unwrap_err();
    t.user().delete("c-k7m2qx9d", false).unwrap_err();
    assert!(t.disk() == before);
    // a new comment never takes the name of a note there
    let id = t.agent("a").add("trips/hut", None, Place::WholeNote, "x").unwrap().id;
    assert_eq!(t.file(&id), t.root.join(format!("trips/{id}.md")));
    assert_eq!(t.disk().len(), before.len() + 1);
}

/// Criterion 5: comments do not need File recovery.
#[test]
fn comments_api_works_without_file_recovery() {
    let t = T::new();
    t.h.off.set(true);
    let id = t.agent("a").add("trips/hut", Some(&hex(NOTE.as_bytes())), Place::Passage { text: "The hut opens in May", before: "", after: "" }, "sure?").unwrap().id;
    let r = t.agent("b").reply(&id, "yes").unwrap().id;
    t.agent("b").edit(&r, "no").unwrap();
    t.save("trips/hut", &format!("New first line.\n{NOTE}"));
    assert_eq!(t.state(), (Some("attached"), Some((HUT.0 + 16, HUT.1 + 16))));
}

#[test]
fn comments_api_resolve_reopen_and_delete() {
    let t = T::new();
    let u = t.user();
    let top = t.on_hut(&u, "a");
    let r1 = u.reply(&top, "b").unwrap().id;
    let r2 = u.reply(&r1, "c").unwrap().id;
    // by any message of the thread; the status is on the top comment only
    assert_eq!(u.set_resolved(&r2, true).unwrap().as_deref(), Some("trips/hut"));
    assert!(t.text(&top).contains("status: resolved\n") && !t.text(&r2).contains("status:"));
    assert!(u.list("trips/hut").unwrap().threads[0].resolved);
    u.set_resolved(&top, false).unwrap();
    assert!(!u.list("trips/hut").unwrap().threads[0].resolved);
    // a message in the middle: the answer to it stays, and says that something is missing
    assert_eq!(u.delete(&r1, false).unwrap(), [r1.clone()]);
    let v = u.list("trips/hut").unwrap();
    assert_eq!(v.threads.iter().map(|t| (t.id.as_str(), t.kind)).collect::<Vec<_>>(), [(top.as_str(), "top"), (r2.as_str(), "missing-parent")]);
    // a whole thread
    let r3 = u.reply(&top, "d").unwrap().id;
    assert_eq!(u.delete(&r3, true).unwrap(), [r3, top]);
    assert_eq!(u.list("trips/hut").unwrap().threads.len(), 1);
    assert!(matches!(u.delete(&r1, false), Err(Error::Unknown(_))));
}

#[test]
fn comments_api_newer_files_are_shown_but_not_changed() {
    let t = T::new();
    let id = t.on_hut(&t.user(), "a");
    let s = t.text(&id).replacen("v: 1\n", "v: 2\n", 1);
    fs::write(t.file(&id), &s).unwrap();
    t.ix.lock().unwrap().upsert(&format!("comments/{id}"), &s);
    let u = t.user();
    assert!(u.list("trips/hut").unwrap().threads[0].messages[0].read_only);
    u.edit(&id, "x").unwrap_err();
    u.set_resolved(&id, true).unwrap_err();
    u.reattach(&id, Place::Selection { from: 0, to: 3, text: "The" }).unwrap_err();
    t.save("trips/hut", &NOTE.replace("in May", "in June"));
    u.refresh("trips/hut").unwrap();
    assert_eq!(t.text(&id), s);
    u.reply(&id, "still possible").unwrap();
}

#[test]
fn comments_api_reattach_keeps_the_quote() {
    let t = T::new();
    let u = t.user();
    let id = t.on_hut(&u, "a");
    t.save("trips/hut", "Bring a warm sleeping bag. We cook ourselves.\n");
    assert_eq!(t.state(), (Some("orphaned"), None));
    u.reattach(&id, Place::Selection { from: 8, to: 25, text: "warm sleeping bag" }).unwrap();
    assert_eq!(t.state(), (Some("changed"), Some((8, 25))));
    let v = u.list("trips/hut").unwrap();
    assert_eq!(v.threads[0].quote.as_deref(), Some("The hut opens in May"));
    // neither a reply nor a comment on the whole note has a passage; `>` in it is no quote
    let r = u.reply(&id, "b").unwrap().id;
    let w = u.add("trips/hut", None, Place::WholeNote, "> cited\n\ntext").unwrap().id;
    for id in [r, w] {
        assert!(matches!(u.reattach(&id, Place::Selection { from: 0, to: 5, text: "Bring" }), Err(Error::NoPassage)));
    }
}

#[test]
fn comments_api_refresh_stores_what_moved_and_only_that() {
    let t = T::new();
    let u = t.user();
    let hut = t.on_hut(&u, "a");
    let bag = u.add("trips/hut", None, Place::Passage { text: "Bring a sleeping bag.", before: "", after: "" }, "b").unwrap().id;
    let old_bag = t.text(&bag);
    // after the save the positions are only worked out, the list writes nothing
    t.save("trips/hut", &NOTE.replace("The hut opens in May", "The big hut opens in May"));
    let before = t.disk();
    assert_eq!(t.state(), (Some("changed"), Some((31, 55))));
    t.agent("a").refresh("trips/hut").unwrap();
    assert!(t.disk() == before, "an agent, or a list, stored a position");
    u.refresh("trips/hut").unwrap();
    assert!(t.text(&hut).contains("start: \"The big hut opens in May\"\n") && t.text(&hut).contains("base-range: [31, 51]\n"));
    assert_eq!(t.text(&bag), old_bag, "nothing near it changed");
    // the index has our bytes, so the watcher sees nothing new
    let ix = t.ix.lock().unwrap();
    assert_eq!(ix.text(&format!("comments/{hut}")), Some(t.text(&hut).as_str()));
}

/// Criterion 6 through the commands: 500 comments, an edit away from all of them.
#[test]
fn comments_api_500_comments_an_edit_elsewhere_writes_no_file() {
    let t = T::new();
    let mut text = String::from("# Log\n\n");
    for i in 0..500 {
        text.push_str(&format!("Paragraph {i} starts here with some words. The claim number {i} of this log is made here. And it ends with other words again.\n\n"));
    }
    text.push_str("The last line is far from everything that somebody commented on, and it can be changed.\n");
    t.save("trips/hut", &text);
    let u = t.user();
    for i in 0..500 {
        u.add("trips/hut", None, Place::Passage { text: &format!("claim number {i} of"), before: "", after: "" }, "source?").unwrap();
    }
    u.refresh("trips/hut").unwrap();
    let edited = text.replace("it can be changed", "it was changed");
    let runs = runs_on_this_thread();
    t.save("trips/hut", &edited);
    assert_eq!(runs_on_this_thread(), runs);
    let before = t.disk();
    let v = u.refresh("trips/hut").unwrap();
    assert_eq!((v.threads.len(), v.threads.iter().filter(|t| t.state == Some("attached")).count()), (500, 500));
    assert!(t.disk() == before, "a comment file was written");
}

/// For the window: which notes have comments at all.
#[test]
fn comments_api_notes_names_only_what_is_there_and_shared() {
    let t = T::new();
    assert!(t.user().notes().is_empty());
    t.on_hut(&t.user(), "a");
    t.user().add("secret/plan", None, Place::WholeNote, "b").unwrap();
    assert_eq!(t.user().notes(), ["secret/plan", "trips/hut"]);
    assert_eq!(t.agent("a").notes(), ["trips/hut"]);
    t.ix.lock().unwrap().remove("trips/hut");
    assert_eq!(t.user().notes(), ["secret/plan"], "a note that is gone");
}

/// "View version": the passage in the version of a message, and in another one.
#[test]
fn comments_api_place_in_an_old_version() {
    let t = T::new();
    let top = t.on_hut(&t.user(), "a");
    let second = NOTE.replace("The trail", "👩\u{200d}👧 The long trail");
    t.save("trips/hut", &second);
    let reply = t.user().reply(&top, "b").unwrap().id;
    t.save("trips/hut", "All is different now.\n");
    let u = t.user();
    assert_eq!(u.stands_on(&top).unwrap(), ("trips/hut".to_string(), Some(hex(NOTE.as_bytes()))));
    assert_eq!(u.stands_on(&reply).unwrap(), ("trips/hut".to_string(), Some(hex(second.as_bytes()))));
    let at = |id: &str, old: &str| u.place_in(id, old.as_bytes()).unwrap().map(|a| (a.from, a.to));
    assert_eq!(at(&top, NOTE), Some(HUT));
    // 👩‍👧 is 5 units, a space, "long " 5
    assert_eq!(at(&reply, &second), Some((HUT.0 + 11, HUT.1 + 11)));
    assert_eq!(at(&top, &second.replace('\n', "\r\n")), Some((HUT.0 + 11, HUT.1 + 11)));
    assert_eq!(at(&top, "All is different now.\n"), None);
    assert_eq!(u.place_in(&top, b"\xff\xfe").unwrap(), None);
    let whole = u.add("trips/hut", None, Place::WholeNote, "c").unwrap().id;
    assert_eq!(at(&whole, NOTE), None);
    assert!(matches!(u.stands_on("c-00000000"), Err(Error::Unknown(_))));
}

/// Asked once by the window after the start; a note nobody commented on is not named.
#[test]
fn comments_api_names_the_notes_with_comments() {
    let t = T::new();
    assert!(t.user().notes().is_empty());
    let id = t.on_hut(&t.user(), "a");
    t.user().add("secret/plan", None, Place::WholeNote, "b").unwrap();
    assert_eq!(t.user().notes(), ["secret/plan", "trips/hut"]);
    assert_eq!(t.agent("a").notes(), ["trips/hut"]);
    t.user().delete(&id, true).unwrap();
    assert_eq!(t.user().notes(), ["secret/plan"]);
}

/// "View version": the passage in the version a comment stands on, and in others.
#[test]
fn comments_api_passage_in_an_older_version() {
    let t = T::new();
    let u = t.user();
    let id = t.on_hut(&u, "a");
    t.save("trips/hut", "New first line.\nThe hut opens in June.\n");
    let reply = u.reply(&id, "b").unwrap().id;
    let now = t.user().list("trips/hut").unwrap().revision;
    assert_eq!(u.stands_on(&id).unwrap(), ("trips/hut".to_string(), Some(hex(NOTE.as_bytes()))));
    assert_eq!(u.stands_on(&reply).unwrap().1, Some(now));
    for id in [&id, &reply] {
        let at = u.place_in(id, NOTE.as_bytes()).unwrap().unwrap();
        assert_eq!((at.from, at.to, at.first_line), (HUT.0, HUT.1, 1));
    }
    let moved = format!("x\n{NOTE}");
    assert_eq!(u.place_in(&id, moved.as_bytes()).unwrap().map(|a| (a.from, a.first_line)), Some((HUT.0 + 2, 2)));
    assert_eq!(u.place_in(&id, b"something else\n").unwrap(), None);
    assert_eq!(u.place_in(&id, &[0xff, 0xfe]).unwrap(), None);
    let whole = u.add("trips/hut", None, Place::WholeNote, "c").unwrap().id;
    assert_eq!(u.place_in(&whole, NOTE.as_bytes()).unwrap(), None);
    // an agent does not get at versions of a note that is not shared
    let hidden = u.add("secret/plan", None, Place::WholeNote, "d").unwrap().id;
    assert!(matches!(t.agent("a").stands_on(&hidden), Err(Error::Unknown(_))));
    assert!(matches!(t.agent("a").place_in(&hidden, NOTE.as_bytes()), Err(Error::Unknown(_))));
}
