// SPDX-License-Identifier: GPL-3.0-or-later
use super::super::author::Author;
use super::super::file::NewComment;
use super::*;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        static N: AtomicU64 = AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!("comments-pins-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }
    fn add(&self, reply_to: Option<&str>, base: &str) -> String {
        let c = CommentFile::new(&NewComment {
            note: "a.md",
            reply_to,
            author: &Author::user(),
            created: "2026-12-30T09:02:00",
            base,
            scope: None,
            quote: "",
            text: "x",
        })
        .unwrap();
        Store::new(&self.0, Folder::load(&self.0)).create(&c, &|_| false).unwrap()
    }
    fn bases(&self) -> Vec<String> {
        open_bases(&self.0).unwrap().into_iter().map(|s| s[..1].to_string()).collect()
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn b(c: char) -> String {
    base_of(&c.to_string().repeat(64))
}

#[test]
fn comments_pins_base_is_a_full_lowercase_hash() {
    let h = "0a".repeat(32);
    assert_eq!(sha_of(&base_of(&h)), Some(h.as_str()));
    for bad in ["", "sha256:", "sha256:ab", h.as_str(), &format!("sha256:{}", "0A".repeat(32)), &format!("sha256:{}/", &h[1..]), &format!("md5:{h}")] {
        assert_eq!(sha_of(bad), None, "{bad}");
    }
}

#[test]
fn comments_pins_every_message_of_an_open_thread() {
    let t = Tmp::new();
    assert!(t.bases().is_empty(), "no comment folder");
    let one = t.add(None, &b('1'));
    let two = t.add(Some(&one), &b('2'));
    t.add(Some(&two), &b('3'));
    let other = t.add(None, &b('4'));
    t.add(None, "sha256:not-a-hash");
    assert_eq!(t.bases(), ["1", "2", "3", "4"]);

    let s = Store::new(&t.0, Folder::default());
    s.change(&one, |c| Ok(c.set_resolved(true)?)).unwrap();
    assert_eq!(t.bases(), ["4"], "resolving releases the whole thread");
    s.change(&one, |c| Ok(c.set_resolved(false)?)).unwrap();
    assert_eq!(t.bases(), ["1", "2", "3", "4"], "reopened");
    s.remove(&other).unwrap();
    assert_eq!(t.bases(), ["1", "2", "3"], "deleted");
    // the top comment is gone, its replies are still shown as an open thread
    s.remove(&one).unwrap();
    assert_eq!(t.bases(), ["2", "3"]);
}

#[test]
fn comments_pins_follow_the_folder_setting() {
    let t = Tmp::new();
    t.add(None, &b('1'));
    fs::create_dir_all(t.0.join(".obsidian")).unwrap();
    fs::write(t.0.join(".obsidian/comments.json"), r#"{"folder":"meta/notes"}"#).unwrap();
    assert!(t.bases().is_empty());
    t.add(None, &b('2'));
    assert!(t.0.join("meta/notes").is_dir());
    assert_eq!(t.bases(), ["2"]);
    // a value that is not allowed counts as not set
    for bad in [r#"{"folder":"../x"}"#, r#"{"folder":7}"#, "{", "[]"] {
        fs::write(t.0.join(".obsidian/comments.json"), bad).unwrap();
        assert_eq!(t.bases(), ["1"], "{bad}");
    }
}

/// Files that have nothing to do with comments never stop the retention.
#[test]
fn comments_pins_ignore_what_is_not_a_comment() {
    let t = Tmp::new();
    fs::write(t.0.join("comments"), "a file").unwrap();
    assert!(t.bases().is_empty());
    fs::remove_file(t.0.join("comments")).unwrap();
    fs::create_dir(t.0.join("comments")).unwrap();
    fs::write(t.0.join("comments/c-00000000.md"), "---\ntype: [\n---\n").unwrap();
    fs::write(t.0.join("comments/c-00000001.md"), b"\xff\xfe").unwrap();
    fs::write(t.0.join("comments/readme.md"), format!("---\ntype: comment\nbase: \"{}\"\n---\n", b('9'))).unwrap();
    assert!(t.bases().is_empty());
    t.add(None, &b('1'));
    assert_eq!(t.bases(), ["1"]);
}

#[cfg(unix)]
#[test]
fn comments_pins_a_linked_folder_holds_no_comments() {
    let t = Tmp::new();
    t.add(None, &b('1'));
    fs::rename(t.0.join("comments"), t.0.join("real")).unwrap();
    std::os::unix::fs::symlink("real", t.0.join("comments")).unwrap();
    assert!(t.bases().is_empty());
}
