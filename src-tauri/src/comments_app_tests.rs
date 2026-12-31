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
    }
}

const NOTE: &str = "The trail is closed in winter. The hut opens in May and sleeps twelve. #real [[Other]]\n";

impl T {
    fn new(tag: &str) -> T {
        let root = std::env::temp_dir().join(format!("opensidian-comments-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("trips")).unwrap();
        fs::write(root.join("trips/hut.md"), NOTE).unwrap();
        fs::write(root.join("Other.md"), "other\n").unwrap();
        let v = Arc::new(Vault { root: OnceLock::new(), index: Arc::new(Mutex::new(Index::default())), lock: OnceLock::new(), seed: Arc::new(Mutex::new(None)) });
        bind_vault(&v, &root).unwrap();
        let mut t = T { root, v, prev: None };
        t.tick(); // the baseline
        t
    }

    fn tick(&mut self) -> watcher::Change {
        watch_tick(&self.v, &mut self.prev)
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
