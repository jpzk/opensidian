// SPDX-License-Identifier: GPL-3.0-or-later
//! Comments (#781) in the app itself: the note writers and the watcher with a
//! real vault on disk. The parts are tested in `comments/`.

use super::*;
use opensidian_lib::comments::{author::Author, file::{CommentFile, NewComment}, folder::Folder, resolve, store::Store, units::NoteText};
use std::sync::Arc;

struct T {
    root: PathBuf,
    v: Arc<Vault>,
    prev: Option<(PathBuf, watcher::Snapshot)>,
}

impl Drop for T {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
        let _ = fs::remove_dir_all(self.root.with_extension("data"));
    }
}

const NOTE: &str = "The trail is closed in winter. The hut opens in May and sleeps twelve. #real [[Other]]\n";

impl T {
    fn new(tag: &str) -> T {
        T::start(tag, false)
    }

    /// File recovery has to be known before the first tick: that one decides if it is on.
    fn with_recovery(tag: &str) -> T {
        T::start(tag, true)
    }

    fn start(tag: &str, recovery: bool) -> T {
        let root = std::env::temp_dir().join(format!("opensidian-comments-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("trips")).unwrap();
        fs::write(root.join("trips/hut.md"), NOTE).unwrap();
        fs::write(root.join("Other.md"), "other\n").unwrap();
        let data = root.with_extension("data");
        let _ = fs::remove_dir_all(&data);
        if recovery {
            hist_test_vault(&root, &data);
        }
        let v = Arc::new(Vault { root: OnceLock::new(), index: Arc::new(Mutex::new(Index::default())), lock: OnceLock::new(), seed: Arc::new(Mutex::new(None)) });
        bind_vault(&v, &root).unwrap();
        let mut t = T { root, v, prev: None };
        t.tick(); // the baseline
        t
    }

    fn tick(&mut self) -> watcher::Change {
        watch_tick(&self.v, &mut self.prev, true)
    }

    /// Tick until something is reported (the walk gate learns of a change a moment later).
    fn tick_for_comments(&mut self) -> watcher::Change {
        for _ in 0..100 {
            let c = self.tick();
            if !c.comments.is_empty() || !c.is_empty() {
                return c;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("the watcher reported nothing");
    }

    fn store(&self) -> Store {
        Store::new(&self.root, Folder::default())
    }

    /// A comment file written by another program, on the hut sentence of `note`.
    fn outside(&self, note: &str) -> String {
        let t = NoteText::new(NOTE);
        let (s, quote) = resolve::describe(&t, &(31..51)).unwrap();
        let c = CommentFile::new(&NewComment {
            note,
            reply_to: None,
            author: &Author::user(),
            created: "2026-12-30T09:02:00",
            base: "sha256:x",
            scope: Some(&s),
            quote: &quote,
            text: "Is this right? #said [[Other]]\n\n- [ ] ask the hut",
        });
        self.store().create(&c.unwrap(), &|_| false).unwrap()
    }

    fn on(&self, note: &str) -> Vec<String> {
        self.v.index.lock().unwrap().comments_on(note)
    }

    fn bytes(&self) -> Vec<(String, Vec<u8>, std::time::SystemTime)> {
        let s = self.store();
        s.ids().unwrap().into_iter().map(|id| {
            let p = self.root.join(s.folder().file(&id));
            (id, fs::read(&p).unwrap(), fs::metadata(&p).unwrap().modified().unwrap())
        }).collect()
    }
}

#[test]
fn comments_watch_a_burst_is_one_change_and_no_note_is_reported() {
    let mut t = T::new("burst");
    fs::create_dir_all(t.root.join("comments")).unwrap();
    let ids: Vec<String> = (0..5).map(|_| t.outside("trips/hut.md")).collect();
    let c = t.tick_for_comments();
    assert_eq!(c.comments, ["trips/hut"], "{c:?}");
    assert!(c.is_empty(), "the file tree is not told about comment files: {c:?}");
    assert!(c.texts.is_empty(), "and agents are not");
    assert_eq!(t.on("trips/hut").len(), 5);
    assert!(t.tick().comments.is_empty(), "a steady tick reports nothing");
    // changed and deleted by another program
    let p = t.root.join(t.store().folder().file(&ids[0]));
    fs::write(&p, fs::read_to_string(&p).unwrap().replace("trips/hut", "Other")).unwrap();
    fs::remove_file(t.root.join(t.store().folder().file(&ids[1]))).unwrap();
    let c = t.tick_for_comments();
    assert_eq!(c.comments, ["Other", "trips/hut"], "the note it left and the one it is on now: {c:?}");
    assert!(c.is_empty(), "{c:?}");
    assert_eq!((t.on("trips/hut").len(), t.on("Other").len()), (3, 1));
}

/// With #775: files other programs add in one go. The note and the image are for the explorer,
/// the comment file is not, and the tick that brings them names the note it is on.
#[test]
fn comments_watch_next_to_a_note_and_an_image_from_outside() {
    let mut t = T::new("explorer");
    t.outside("trips/hut.md");
    fs::write(t.root.join("trips/new.md"), "new\n").unwrap();
    fs::write(t.root.join("trips/map.png"), b"png").unwrap();
    // what the ticks told the window, until all three are in
    let (mut comments, mut notes, mut files) = (vec![], vec![], vec![]);
    for _ in 0..100 {
        let c = t.tick();
        assert!(c.removed.is_empty() && c.modified.is_empty() && c.renamed.is_empty(), "{c:?}");
        comments.extend(c.comments);
        notes.extend(c.added);
        files.extend(c.files.added);
        if !comments.is_empty() && !notes.is_empty() && !files.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!((comments, notes, files), (vec!["trips/hut".to_string()], vec!["trips/new".to_string()], vec!["trips/map.png".to_string()]));
    // the lists the explorer reads, and the same after a restart
    let mut fresh = Index::build(&t.root);
    let mut live = t.v.index.lock().unwrap();
    for ix in [&mut *live, &mut fresh] {
        assert_eq!(ix.names(), ["Other", "trips/hut", "trips/new"]);
        assert_eq!(ix.images(), ["trips/map.png"]);
        assert_eq!(ix.comments_on("trips/hut").len(), 1);
    }
}

#[test]
fn comments_watch_ignores_our_own_writes() {
    let mut t = T::new("own");
    let id = {
        // as the comment commands do it: file and index under the index lock
        let v = t.v.clone();
        let mut ix = v.index.lock().unwrap();
        let id = t.outside("trips/hut.md");
        ix.upsert(&format!("comments/{id}"), &t.store().text(&id).unwrap());
        id
    };
    for _ in 0..3 {
        let c = t.tick();
        assert!(c.comments.is_empty() && c.is_empty(), "{c:?}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(t.on("trips/hut"), [format!("comments/{id}")]);
}

#[test]
fn comments_watch_our_comment_deleted_outside_before_a_walk() {
    let mut t = T::new("ghost");
    {
        let v = t.v.clone();
        let mut ix = v.index.lock().unwrap();
        let id = t.outside("trips/hut.md");
        ix.upsert(&format!("comments/{id}"), &t.store().text(&id).unwrap());
    }
    fs::remove_dir_all(t.root.join("comments")).unwrap();
    let c = t.tick_for_comments();
    assert_eq!(c.comments, ["trips/hut"], "{c:?}");
    assert!(c.removed.is_empty() && t.on("trips/hut").is_empty());
}

#[test]
fn comments_are_left_out_of_search_graph_backlinks_and_tags() {
    let mut t = T::new("hidden");
    t.outside("trips/hut.md");
    t.tick_for_comments();
    // as the watcher left the index, and as a restart builds it
    let mut fresh = Index::build(&t.root);
    let mut live = t.v.index.lock().unwrap();
    for ix in [&mut *live, &mut fresh] {
        assert_eq!(ix.names(), ["Other", "trips/hut"]);
        assert!(search_docs(ix.docs(), "is this right").is_empty());
        assert_eq!(search_docs(ix.docs(), "hut opens").len(), 1, "only the note, not the quote");
        assert_eq!(ix.backlinks("Other"), ["trips/hut"]);
        assert_eq!(ix.tag_counts().into_keys().collect::<Vec<_>>(), ["real"]);
        assert_eq!(ix.graph().graph.nodes.len(), 2);
        assert_eq!(ix.comments_on("trips/hut").len(), 1);
    }
}

#[test]
fn comments_follow_a_note_renamed_in_the_app() {
    let mut t = T::new("rename");
    let (a, b) = (t.outside("trips/hut.md"), t.outside("Other.md"));
    let newer = t.outside("trips/hut.md");
    let file = |id: &str| t.root.join(t.store().folder().file(id));
    fs::write(file(&newer), fs::read_to_string(file(&newer)).unwrap().replacen("v: 1\n", "v: 2\n", 1)).unwrap();
    let (old_a, old_b, old_newer) = (fs::read_to_string(file(&a)).unwrap(), fs::read(file(&b)).unwrap(), fs::read(file(&newer)).unwrap());
    {
        let v = t.v.clone();
        let mut ix = v.index.lock().unwrap();
        // the move alone, before the user is asked about the links
        move_note_in(&t.root, &mut ix, "trips/hut", "trips/2027/Hütte #1").unwrap();
    }
    assert_eq!(fs::read_to_string(file(&a)).unwrap(), old_a.replace("[[trips/hut]]", "[[trips/2027/Hütte #1]]"), "only `note` changed");
    assert_eq!(fs::read(file(&b)).unwrap(), old_b);
    assert_eq!(fs::read(file(&newer)).unwrap(), old_newer, "a newer version is never rewritten");
    assert_eq!(t.on("trips/2027/Hütte #1"), [format!("comments/{a}")]);
    assert_eq!(fs::read_to_string(t.root.join("trips/2027/Hütte #1.md")).unwrap(), NOTE);
    // what the watcher sees next is our own work
    let c = t.tick();
    assert!(!c.comments.iter().any(|n| n.contains("Hütte")), "{c:?}");
}

/// Criterion 6 of #781 part 1, the save itself: it looks for no scope and touches no comment.
#[test]
fn comments_saving_a_note_does_not_resolve_and_writes_no_comment_file() {
    let mut t = T::new("save");
    for _ in 0..20 {
        t.outside("trips/hut.md");
    }
    t.tick_for_comments();
    let (files, runs) = (t.bytes(), resolve::runs_on_this_thread());
    // also with an edit inside the scope: the hints are the background pass's job
    for text in [format!("{NOTE}more\n"), NOTE.replace("in May", "in June"), String::new()] {
        write_note_inner(&t.v, "trips/hut", &text, None).unwrap();
        assert_eq!(fs::read_to_string(t.root.join("trips/hut.md")).unwrap(), text);
    }
    assert_eq!(resolve::runs_on_this_thread(), runs, "a save searched for a scope");
    assert!(t.bytes() == files, "a save wrote a comment file");
    // the counter works
    resolve::resolve(&NoteText::new(NOTE), None, None, None, &mut resolve::search_budget());
    assert_eq!(resolve::runs_on_this_thread(), runs + 1);
    assert!(t.tick().comments.is_empty());
}

/// The window's commands on a real vault: one round, seen by the watcher as our own work, and
/// the note keeps its bytes (criterion 7).
#[test]
fn comments_commands_round_leaves_the_note_and_the_watcher_alone() {
    use opensidian_lib::comments::api::Place;
    let mut t = T::with_recovery("cmds");
    let hut = t.root.join("trips/hut.md");
    let (bytes, time) = (fs::read(&hut).unwrap(), fs::metadata(&hut).unwrap().modified().unwrap());
    let user = |v: &Vault, text: &str, place: Place<'_>| commentcmd::as_user(v, |c| c.add("trips/hut", None, place, text));

    let sel = Place::Selection { from: 31, to: 51, text: "The hut opens in May" };
    let w = user(&t.v, "Is this right?", sel).unwrap();
    let whole = user(&t.v, "Good note.", Place::WholeNote).unwrap();
    // the selection is not there any more
    let old = Place::Selection { from: 30, to: 50, text: "The hut opens in May" };
    assert!(user(&t.v, "x", old).unwrap_err().contains("changed"));
    let r = commentcmd::as_user(&t.v, |c| c.reply(&w.id, "Yes.")).unwrap();
    commentcmd::as_user(&t.v, |c| c.edit(&r.id, "Yes, it is.")).unwrap();
    commentcmd::as_user(&t.v, |c| c.set_resolved(&w.id, true)).unwrap();
    let view = commentcmd::as_user(&t.v, |c| c.refresh("trips/hut")).unwrap();
    let ids: Vec<_> = view.threads.iter().map(|x| (x.id.as_str(), x.resolved, x.messages.len())).collect();
    assert_eq!(ids, [(whole.id.as_str(), false, 1), (w.id.as_str(), true, 2)]);
    commentcmd::as_user(&t.v, |c| c.delete(&whole.id, false)).unwrap();
    assert_eq!(t.bytes().len(), 2);

    for _ in 0..3 {
        let c = t.tick();
        assert!(c.comments.is_empty() && c.is_empty(), "{c:?}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!((fs::read(&hut).unwrap(), fs::metadata(&hut).unwrap().modified().unwrap()), (bytes, time));
}

/// Criterion 4 through the commands: commenting keeps the version it stands on, "History
/// length" does not take it while the thread is open, and it goes after resolve.
#[test]
fn comments_commands_keep_the_base_version_until_resolved() {
    use opensidian_lib::comments::{api::Place, pins};
    let t = T::with_recovery("pins");
    let sel = Place::Selection { from: 31, to: 51, text: "The hut opens in May" };
    let w = commentcmd::as_user(&t.v, |c| c.add("trips/hut", None, sel, "?")).unwrap();
    // the passage is written anew: only the kept version still tells where it was
    write_note_inner(&t.v, "trips/hut", "The trail is closed in winter. Opening is in June and it sleeps twelve.\n", None).unwrap();
    // and it is in history: the newest version of a note is always kept, here that must not be the old one
    FILEHIST.with(&t.root, &hist_locate, |h| h.snapshot_now("trips/hut.md", filehist::now_ms()).unwrap().unwrap()).unwrap();
    let much_later = filehist::now_ms() + 400 * 86_400_000;
    let prune_and_look = || {
        FILEHIST.with(&t.root, &hist_locate, |h| {
            h.prune(much_later, &pins::open_bases(&t.root).unwrap()).unwrap();
            h.version_by_hash("trips/hut.md", &w.revision).map(|v| v.1)
        }).expect("File recovery is on")
    };
    assert_eq!(prune_and_look().as_deref(), Some(NOTE.as_bytes()));
    commentcmd::as_user(&t.v, |c| c.set_resolved(&w.id, true)).unwrap();
    assert_eq!(prune_and_look(), None, "not released after resolve");
}

/// The command behind "View version": the exact version, another one, and none.
#[test]
fn comments_commands_version_of_a_message() {
    use opensidian_lib::comments::api::Place;
    let t = T::with_recovery("version");
    let sel = Place::Selection { from: 31, to: 51, text: "The hut opens in May" };
    let w = commentcmd::as_user(&t.v, |c| c.add("trips/hut", None, sel, "?")).unwrap();
    write_note_inner(&t.v, "trips/hut", "New. The trail is closed in winter. The hut opens in May and sleeps twelve.\n", None).unwrap();
    let newer = FILEHIST.with(&t.root, &hist_locate, |h| h.snapshot_now("trips/hut.md", filehist::now_ms()).unwrap().unwrap()).unwrap().0;
    let look = |id: &str, seq| commentcmd::as_user(&t.v, |c| commentcmd::version_of(c, &t.root, id, seq)).map(|v| serde_json::to_value(v).unwrap());
    let v = look(&w.id, None).unwrap();
    assert_eq!((v["path"].as_str(), v["exact"].as_bool(), v["at"]["from"].as_u64(), v["at"]["to"].as_u64()), (Some("trips/hut.md"), Some(true), Some(31), Some(51)), "{v}");
    let n = look(&w.id, Some(newer.seq)).unwrap();
    assert_eq!((n["seq"].as_u64(), n["exact"].as_bool(), n["at"]["from"].as_u64()), (Some(newer.seq), Some(false), Some(36)), "{n}");
    assert_eq!(look(&w.id, Some(9999)).unwrap(), serde_json::Value::Null);
    // a version of another note is not shown as one of this note
    write_note_inner(&t.v, "other", "Another note. The hut opens in May, too.\n", None).unwrap();
    let other = FILEHIST.with(&t.root, &hist_locate, |h| h.snapshot_now("other.md", filehist::now_ms()).unwrap().unwrap()).unwrap().0;
    assert_eq!(look(&w.id, Some(other.seq)).unwrap(), serde_json::Value::Null, "the version of another note");
    assert!(look("c-00000000", None).is_err());
    FILEHIST.with(&t.root, &hist_locate, |h| h.clear().unwrap()).unwrap();
    assert_eq!(look(&w.id, None).unwrap(), serde_json::Value::Null, "history cleared");
}
