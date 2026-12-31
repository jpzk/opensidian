// SPDX-License-Identifier: GPL-3.0-or-later
use super::super::author::Author;
use super::super::file::NewComment;
use super::super::thread::{self, Parent};
use super::*;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

/// A vault in its own temp folder, removed at the end.
struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        static N: AtomicU64 = AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!("comments-store-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("vault")).unwrap();
        Tmp(d)
    }
    fn vault(&self) -> PathBuf {
        self.0.join("vault")
    }
    fn store(&self) -> Store {
        Store::new(&self.vault(), Folder::default())
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn msg(reply_to: Option<&str>, text: &str) -> CommentFile {
    CommentFile::new(&NewComment {
        note: "a.md",
        reply_to,
        author: &Author::user(),
        created: "2026-12-30T09:02:00",
        base: "sha256:ab",
        scope: None,
        quote: "",
        text,
    })
    .unwrap()
}

const FREE: &dyn Fn(&str) -> bool = &|_| false;

/// Random bytes that repeat: 0, 0, 1, 1, 2, 2, ...
fn repeating() -> impl FnMut(&mut [u8]) -> io::Result<()> {
    let mut n = 0u8;
    move |b: &mut [u8]| {
        b.fill(0);
        b[4] = n / 2;
        n += 1;
        Ok(())
    }
}

#[test]
fn comments_store_id_clash_never_overwrites() {
    let t = Tmp::new();
    let s = t.store();
    let mut rnd = repeating();
    let a = s.create_with(&msg(None, "first"), FREE, &mut rnd).unwrap();
    assert_eq!(a, "c-00000000");
    // the same id comes again: the file is there, the next one is taken
    let b = s.create_with(&msg(None, "second"), FREE, &mut rnd).unwrap();
    assert_eq!(b, "c-00000001");
    assert_eq!(s.read(&a).unwrap().text(), "first");
    // used in another folder of the vault
    let c = s.create_with(&msg(None, "third"), &|id| id == "c-00000001" || id == "c-00000002", &mut rnd).unwrap();
    assert_eq!(c, "c-00000003");
    // a random source that is stuck ends in an error, not in a loop
    let r = s.create_with(&msg(None, "x"), FREE, &mut |b: &mut [u8]| { b.fill(0); Ok(()) });
    assert!(matches!(r, Err(StoreError::NoId)));
    assert_eq!(s.ids().unwrap(), ["c-00000000", "c-00000001", "c-00000003"]);
    assert_eq!(s.read(&a).unwrap().text(), "first");
}

#[test]
fn comments_store_two_replies_made_separately_both_survive() {
    // two devices with the same comment, offline, each writes a reply
    let (one, two) = (Tmp::new(), Tmp::new());
    let top = one.store().create(&msg(None, "question"), FREE).unwrap();
    let f = format!("comments/{top}.md");
    fs::create_dir_all(two.vault().join("comments")).unwrap();
    fs::copy(one.vault().join(&f), two.vault().join(&f)).unwrap();
    let r1 = one.store().create(&msg(Some(&top), "from one"), FREE).unwrap();
    let r2 = two.store().create(&msg(Some(&top), "from two"), FREE).unwrap();
    assert_ne!(r1, r2);
    // sync: the files of both, no file differs under the same name
    for e in fs::read_dir(two.vault().join("comments")).unwrap() {
        let e = e.unwrap();
        let to = one.vault().join("comments").join(e.file_name());
        if to.exists() {
            assert_eq!(fs::read(&to).unwrap(), fs::read(e.path()).unwrap());
        }
        fs::copy(e.path(), to).unwrap();
    }
    let s = one.store();
    let msgs = s.ids().unwrap().into_iter().map(|id| {
        let p = s.read(&id).unwrap().reply_to().map_or(Parent::None, Parent::Id);
        (id, p)
    });
    let th = thread::threads(&msgs.collect());
    let mut want = vec![r1.clone(), r2.clone()];
    want.sort();
    assert_eq!((th.len(), &th[0].root, &th[0].replies), (1, &top, &want));
    assert_eq!((s.read(&r1).unwrap().text(), s.read(&r2).unwrap().text()), ("from one".into(), "from two".into()));
}

#[test]
fn comments_store_change_writes_only_when_a_byte_changes() {
    let t = Tmp::new();
    let s = t.store();
    let id = s.create(&msg(None, "one"), FREE).unwrap();
    assert!(!s.change(&id, |c| Ok(c.set_resolved(false)?)).unwrap());
    assert!(!s.change(&id, |c| Ok(c.set_text("one")?)).unwrap());
    assert!(s.change(&id, |c| Ok(c.set_text("two")?)).unwrap());
    assert_eq!(s.read(&id).unwrap().text(), "two");
}

#[test]
fn comments_store_change_starts_again_on_a_foreign_write() {
    let t = Tmp::new();
    let s = t.store();
    let id = s.create(&msg(None, "one"), FREE).unwrap();
    let p = t.vault().join(format!("comments/{id}.md"));
    let mut n = 0;
    s.change(&id, |c| {
        n += 1;
        if n == 1 {
            let mut other = s.read(&id).unwrap();
            other.set_text("from outside").unwrap();
            fs::write(&p, other.render().unwrap()).unwrap();
        }
        Ok(c.set_resolved(true)?)
    })
    .unwrap();
    let c = s.read(&id).unwrap();
    assert_eq!((n, c.text().as_str(), c.resolved()), (2, "from outside", true));
    // a file that never holds still is left alone
    let r = s.change(&id, |c| {
        n += 1;
        fs::write(&p, msg(None, &format!("busy {n}")).render().unwrap()).unwrap();
        Ok(c.set_text("mine")?)
    });
    assert!(matches!(r, Err(StoreError::Busy)));
}

#[test]
fn comments_store_newer_version_is_not_rewritten() {
    let t = Tmp::new();
    let s = t.store();
    let id = s.create(&msg(None, "one"), FREE).unwrap();
    let p = t.vault().join(format!("comments/{id}.md"));
    let newer = fs::read_to_string(&p).unwrap().replacen("v: 1\n", "v: 2\nfuture: {a: 1}\n", 1);
    fs::write(&p, &newer).unwrap();
    let r = s.change(&id, |c| Ok(c.set_text("two")?));
    assert!(matches!(r, Err(StoreError::File(FileError::NewerVersion))));
    assert_eq!(fs::read_to_string(&p).unwrap(), newer);
}

#[test]
fn comments_store_ids_cannot_be_paths() {
    let t = Tmp::new();
    let s = t.store();
    fs::write(t.vault().join("note.md"), "---\ntype: comment\n---\nx").unwrap();
    for bad in ["", "../note", "note", "c-../../x", "c-k7m2qx9d.md", "/etc/passwd", "C-K7M2QX9D", "c-k7m2qx9d/.."] {
        assert!(matches!(s.read(bad), Err(StoreError::BadId)), "{bad}");
        assert!(matches!(s.change(bad, |_| Ok(())), Err(StoreError::BadId)), "{bad}");
        assert!(matches!(s.remove(bad), Err(StoreError::BadId)), "{bad}");
    }
    assert!(matches!(s.read("c-k7m2qx9d"), Err(StoreError::Unknown(_))));
    assert!(t.vault().join("note.md").exists());
}

#[test]
fn comments_store_lists_only_comment_files() {
    let t = Tmp::new();
    let s = t.store();
    assert!(s.ids().unwrap().is_empty(), "no folder yet");
    let id = s.create(&msg(None, "one"), FREE).unwrap();
    let d = t.vault().join("comments");
    fs::write(d.join("readme.md"), "x").unwrap();
    fs::create_dir_all(d.join("c-00000000.md")).unwrap();
    fs::create_dir_all(d.join("sub")).unwrap();
    fs::write(d.join("sub/c-11111111.md"), "x").unwrap();
    assert_eq!(s.ids().unwrap(), [id.clone()]);
    // a note that only has the name of a comment is not deleted
    fs::write(d.join("c-22222222.md"), "my note").unwrap();
    assert!(matches!(s.remove("c-22222222"), Err(StoreError::File(FileError::NotAComment))));
    assert!(d.join("c-22222222.md").exists());
    s.remove(&id).unwrap();
    assert!(matches!(s.read(&id), Err(StoreError::Unknown(_))));
}

#[test]
fn comments_store_leaves_no_other_file_behind() {
    let t = Tmp::new();
    let s = t.store();
    let id = s.create(&msg(None, "one"), FREE).unwrap();
    s.change(&id, |c| Ok(c.set_text("two")?)).unwrap();
    let names: Vec<String> = fs::read_dir(t.vault().join("comments")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert_eq!(names, [format!("{id}.md")]);
}

#[cfg(unix)]
#[test]
fn comments_store_refuses_a_symlinked_folder_or_file() {
    use std::os::unix::fs::symlink;
    let t = Tmp::new();
    let s = t.store();
    let out = t.0.join("outside");
    fs::create_dir_all(&out).unwrap();
    fs::create_dir_all(t.vault().join("inside")).unwrap();
    for target in [out.clone(), t.vault().join("inside")] {
        let link = t.vault().join("comments");
        symlink(&target, &link).unwrap();
        assert!(s.create(&msg(None, "x"), FREE).is_err());
        assert!(s.ids().is_err());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0, "written through a symlink");
        fs::remove_file(&link).unwrap();
    }
    // a link in place of a comment file
    let secret = out.join("secret.md");
    fs::write(&secret, msg(None, "secret").render().unwrap()).unwrap();
    fs::create_dir_all(t.vault().join("comments")).unwrap();
    symlink(&secret, t.vault().join("comments/c-00000000.md")).unwrap();
    assert!(s.ids().unwrap().is_empty());
    assert!(s.read("c-00000000").is_err());
    assert!(s.change("c-00000000", |c| Ok(c.set_text("x")?)).is_err());
    assert_eq!(CommentFile::parse(&fs::read(&secret).unwrap()).unwrap().text(), "secret");
}
