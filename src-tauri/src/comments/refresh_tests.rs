// SPDX-License-Identifier: GPL-3.0-or-later
use super::super::author::Author;
use super::super::file::NewComment;
use super::super::folder::Folder;
use super::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

struct Tmp(PathBuf);

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const BASE: &str = "sha256:old";

/// A vault with comments on `texts` (each once in `note`), made on version `note`.
fn vault(note: &str, texts: &[&str]) -> (Tmp, Store) {
    static N: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!("comments-refresh-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let s = Store::new(&d, Folder::default());
    let t = NoteText::new(note);
    for text in texts {
        let i = t.text().find(text).unwrap();
        let (scope, quote) = describe(&t, &(i..i + text.len())).unwrap();
        let c = CommentFile::new(&NewComment {
            note: "a.md",
            reply_to: None,
            author: &Author::user(),
            created: "2026-12-30T09:02:00",
            base: BASE,
            scope: Some(&scope),
            quote: &quote,
            text: "why?",
        });
        s.create(&c.unwrap(), &|_| false).unwrap();
    }
    (Tmp(d), s)
}

/// name -> (bytes, time of the last write)
fn disk(t: &Tmp) -> BTreeMap<String, (Vec<u8>, SystemTime)> {
    let Ok(l) = fs::read_dir(t.0.join("comments")) else { return BTreeMap::new() };
    l.map(|e| {
        let e = e.unwrap();
        (e.file_name().into_string().unwrap(), (fs::read(e.path()).unwrap(), e.metadata().unwrap().modified().unwrap()))
    })
    .collect()
}

/// One background pass. Returns the states and how many files were written.
fn pass(s: &Store, now: &str, old: Option<&str>) -> (Vec<State>, usize) {
    let now = NoteText::new(now);
    let files: Vec<(String, CommentFile)> = s.ids().unwrap().into_iter().map(|id| (id.clone(), s.read(&id).unwrap())).collect();
    let mut asked = 0;
    let at = locate_all(&now, files.iter().map(|(_, c)| c), &mut |b| {
        asked += 1;
        assert_eq!(b, BASE);
        old.map(|o| o.as_bytes().to_vec())
    });
    assert!(asked <= 1, "one version is read and compared once, not once per comment: {asked}");
    let w = save_hints(s, &now, files.iter().zip(&at).map(|((id, c), l)| (id.as_str(), c, l)));
    let n = w.iter().filter(|(_, r)| *r.as_ref().unwrap()).count();
    (at.iter().map(|l| l.state).collect(), n)
}

/// 500 paragraphs, longer than the text kept around a scope.
fn big_note() -> (String, Vec<String>) {
    let scopes: Vec<String> = (0..500).map(|i| format!("claim number {i:03} of the list")).collect();
    let note = scopes.iter().enumerate().map(|(i, s)| format!("Paragraph {i:03} starts with some words that nobody commented on. Then {s}, and it ends with as many other words again.\n\n")).collect();
    (note, scopes)
}

/// Criterion 6 of #781 part 1.
#[test]
fn comments_500_an_edit_outside_all_scopes_writes_no_file() {
    let (note, scopes) = big_note();
    let (t, s) = vault(&note, &scopes.iter().map(String::as_str).collect::<Vec<_>>());
    let before = disk(&t);
    assert_eq!(before.len(), 500);
    let edited = format!("A new first line.\n\n{}The end.\n", note.replace("Paragraph 250 starts with", "Paragraph 250 begins, after an edit, with"));
    assert_ne!(edited, note);
    // with the version commented on, and without it (other device, history off)
    for old in [Some(note.as_str()), None] {
        let (states, written) = pass(&s, &edited, old);
        assert!(states.iter().all(|x| *x == State::Attached), "{states:?}");
        assert_eq!(written, 0);
        assert!(disk(&t) == before, "bytes and write times are the same");
    }
    // the check can see a write: an edit inside one scope writes that one file
    let edited = note.replace("claim number 250 of", "claim number 250 out of");
    let (states, written) = pass(&s, &edited, Some(&note));
    assert_eq!((states.iter().filter(|x| **x == State::Changed).count(), written), (1, 1));
    let after = disk(&t);
    assert_eq!(after.iter().filter(|(k, v)| before[*k] != **v).count(), 1);
    assert_eq!(pass(&s, &edited, Some(&note)).1, 0, "and not again");
}

#[test]
fn comments_refresh_keeps_base_quote_and_unknown_properties() {
    let note = "The trail is closed. The hut opens in May and sleeps twelve.\n";
    let (t, s) = vault(note, &["The hut opens in May"]);
    let id = s.ids().unwrap().remove(0);
    let p = t.0.join(Folder::default().file(&id));
    fs::write(&p, fs::read_to_string(&p).unwrap().replacen("v: 1\n", "v: 1\nmine: [1, 2]\n", 1)).unwrap();
    let old = s.read(&id).unwrap();
    assert_eq!(pass(&s, &note.replace("in May", "in June"), Some(note)), (vec![State::Changed], 1));
    let new = s.read(&id).unwrap();
    assert_eq!(new.scope().unwrap().start, "The hut opens in June");
    assert_eq!(new.scope().unwrap().base_range, old.scope().unwrap().base_range);
    assert_eq!((new.base(), new.quote(), new.text()), (old.base(), old.quote(), old.text()));
    assert!(fs::read_to_string(&p).unwrap().contains("mine: [1, 2]\n"));
}

#[test]
fn comments_refresh_leaves_lost_and_newer_ones_alone() {
    let note = "The trail is closed. The hut opens in May and sleeps twelve.\n";
    let (t, s) = vault(note, &["The hut opens in May"]);
    let before = disk(&t);
    assert_eq!(pass(&s, "Something else entirely.\n", Some(note)), (vec![State::Orphaned], 0), "the hints stay for the next version");
    assert!(disk(&t) == before);
    let id = s.ids().unwrap().remove(0);
    let p = t.0.join(Folder::default().file(&id));
    fs::write(&p, fs::read_to_string(&p).unwrap().replacen("v: 1\n", "v: 2\n", 1)).unwrap();
    assert_eq!(pass(&s, &note.replace("in May", "in June"), Some(note)), (vec![State::Changed], 0), "written by a newer version");
}

#[test]
fn comments_refresh_does_not_undo_an_attach_made_meanwhile() {
    let note = "The trail is closed. The hut opens in May and sleeps twelve.\n";
    let (_t, s) = vault(note, &["The hut opens in May"]);
    let id = s.ids().unwrap().remove(0);
    let seen = s.read(&id).unwrap();
    let edited = NoteText::new(&note.replace("in May", "in June"));
    let at = locate_all(&edited, [&seen], &mut |_| Some(note.as_bytes().to_vec()));
    // the user attaches it to the first sentence before the hints are written
    let (first, _) = describe(&edited, &(0..20)).unwrap();
    s.change(&id, |c| c.reattach("sha256:new", &first).map_err(Into::into)).unwrap();
    let w = save_hints(&s, &edited, [(id.as_str(), &seen, &at[0])]);
    assert!(matches!(w.as_slice(), [(_, Ok(false))]));
    assert_eq!(s.read(&id).unwrap().scope().unwrap(), first);
}

/// Without `base-range` the version is of no use, so it is not read and compared, and a
/// comparison that took too long cannot turn "not in the note" into "not known".
#[test]
fn comments_refresh_without_a_base_range_the_version_is_not_asked_for() {
    let note = "The trail is closed. The hut opens in May and sleeps twelve.\n";
    let (t, s) = vault(note, &["The hut opens in May"]);
    let id = s.ids().unwrap().remove(0);
    let p = t.0.join(Folder::default().file(&id));
    let text = fs::read_to_string(&p).unwrap();
    let cut: String = text.split_inclusive('\n').filter(|l| !l.starts_with("base-range:")).collect();
    assert_ne!(cut, text);
    fs::write(&p, cut).unwrap();
    let c = s.read(&id).unwrap();
    assert!(c.base().is_some() && c.scope().unwrap().base_range.is_none());
    for (now, state) in [(note, State::Attached), ("Something else entirely.\n", State::Orphaned)] {
        let at = locate_all(&NoteText::new(now), [&c], &mut |_| panic!("the version was asked for"));
        assert_eq!(at[0].state, state);
    }
}
