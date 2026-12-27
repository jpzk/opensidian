// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! Vault-anchored reads/writes for the file-recovery store (restore writes,
//! snapshot reads). Every vault-relative path is resolved component by
//! component from the vault root; a symlinked or non-directory parent is
//! refused, so a link inside the vault can never steer a read or a write
//! outside it. Reads check that the opened handle is the regular file
//! `lstat` saw. Temp files are `create_new` and renamed over the target.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

fn refused(rel: &str, why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, format!("{rel}: {why}"))
}

fn components(rel: &str) -> io::Result<Vec<&str>> {
    let parts: Vec<&str> = rel.split('/').collect();
    if rel.is_empty() || parts.iter().any(|c| c.is_empty() || *c == "." || *c == ".." || c.contains('\\') || c.contains('\0')) {
        return Err(refused(rel, "not a plain vault-relative path"));
    }
    // each segment must be exactly one native normal component (a Windows
    // prefix like `C:` or a root would make PathBuf::push leave the root);
    // enforced here, independent of upstream path validation
    for c in &parts {
        let mut it = Path::new(c).components();
        match (it.next(), it.next()) {
            (Some(std::path::Component::Normal(n)), None) if n == std::ffi::OsStr::new(c) => {}
            _ => return Err(refused(rel, "not a plain vault-relative path")),
        }
    }
    Ok(parts)
}

/// Absolute path of `rel` under `root` after checking that every parent
/// directory is a real directory (not a symlink). `create` makes missing
/// parents one level at a time (each re-checked). Returns `Ok(None)` when a
/// parent is missing and `create` is false.
pub fn anchored(root: &Path, rel: &str, create: bool) -> io::Result<Option<PathBuf>> {
    let parts = components(rel)?;
    let mut p = root.to_path_buf();
    for c in &parts[..parts.len() - 1] {
        let c = spelled(&p, c);
        p.push(&c);
        let md = match fs::symlink_metadata(&p) {
            Ok(md) => md,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !create {
                    return Ok(None);
                }
                match fs::create_dir(&p) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e),
                }
                fs::symlink_metadata(&p)?
            }
            Err(e) => return Err(e),
        };
        if md.file_type().is_symlink() {
            return Err(refused(rel, "a parent directory is a symlink"));
        }
        if !md.is_dir() {
            return Err(refused(rel, "a parent is not a directory"));
        }
    }
    let last = spelled(&p, parts[parts.len() - 1]);
    p.push(&last);
    Ok(Some(p))
}

/// The on-disk spelling of the single component `name` inside `dir`. Store
/// keys are NFC (FR-STORE-04); a file may be NFD (or otherwise
/// canonically equivalent) on disk. `name` itself when that entry exists or
/// the name is ASCII; else the entry of `dir` whose NFC form equals
/// NFC(`name`) (the first by byte order if several); else `name` (a new
/// file is created with the key's NFC spelling, as stock recreates it).
fn spelled(dir: &Path, name: &str) -> String {
    if name.is_ascii() {
        return name.to_string();
    }
    // macOS (APFS) is normalization-INSENSITIVE but name-preserving: the
    // lstat of the NFC key succeeds on an NFD file, so the shortcut below
    // would hand back the key's spelling and a restore's rename would lay
    // that spelling over the file's own. There the stored spelling always
    // comes from the directory listing (no shortcut).
    #[cfg(not(target_os = "macos"))]
    match fs::symlink_metadata(dir.join(name)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        _ => return name.to_string(),
    }
    let want = super::nfc(name);
    let Ok(rd) = fs::read_dir(dir) else { return name.to_string() };
    let mut hits: Vec<String> =
        rd.filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| super::nfc(n) == want).collect();
    hits.sort();
    hits.into_iter().next().unwrap_or_else(|| name.to_string())
}

#[cfg(unix)]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.len() == b.len() && a.modified().ok() == b.modified().ok()
}

/// What [`read_regular`] found at a vault path.
#[derive(Debug)]
pub enum Found {
    Missing,
    /// Symlink, directory, device, … (never followed).
    NotRegular,
    /// Larger than the caller's limit (size given); not read.
    TooLarge(u64),
    Bytes(Vec<u8>, fs::Metadata),
}

/// Read the regular file at `rel` (anchored, no symlink anywhere on the
/// path). The opened handle must be the file `lstat` reported; a swap in
/// between is an error, not a silent read of something else.
pub fn read_regular(root: &Path, rel: &str, max: u64) -> io::Result<Found> {
    let Some(p) = anchored(root, rel, false)? else { return Ok(Found::Missing) };
    let before = match fs::symlink_metadata(&p) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Found::Missing),
        Err(e) => return Err(e),
    };
    if !before.file_type().is_file() {
        return Ok(Found::NotRegular);
    }
    if before.len() > max {
        return Ok(Found::TooLarge(before.len()));
    }
    // #250: the open goes through vaultfs (one O_NOFOLLOW openat per component from the
    // held root, leaf re-checked on the fd), on the spelling anchored() resolved: a leaf
    // swapped for a symlink or a FIFO after the lstat above is refused, never followed
    let spelled = p.strip_prefix(root).map_err(|_| refused(rel, "not under the vault root"))?;
    let f = match crate::vaultfs::Vault::open(root).and_then(|v| v.open_read(spelled)) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Found::Missing),
        Err(e) => return Err(e),
    };
    let opened = f.metadata()?;
    if !opened.is_file() || !same_file(&before, &opened) {
        return Err(refused(rel, "file changed while it was opened"));
    }
    let mut buf = Vec::with_capacity(usize::try_from(opened.len().min(max)).unwrap_or(0));
    f.take(max.saturating_add(1)).read_to_end(&mut buf)?;
    if buf.len() as u64 > max {
        return Ok(Found::TooLarge(buf.len() as u64));
    }
    Ok(Found::Bytes(buf, opened))
}

/// Write `bytes` to `rel` atomically: parents anchored (created as real
/// directories), a fresh `create_new` temp file named `{tmp_prefix}{tag}`
/// next to the target, fsync, rename over the target. The temp file is
/// removed on failure.
pub fn write_atomic(root: &Path, rel: &str, bytes: &[u8], tmp_name: &str) -> io::Result<PathBuf> {
    let dst = anchored(root, rel, true)?.ok_or_else(|| refused(rel, "parent missing"))?;
    let dir = dst.parent().ok_or_else(|| refused(rel, "no parent"))?.to_path_buf();
    if tmp_name.contains('/') || tmp_name.is_empty() {
        return Err(refused(rel, "bad temp name"));
    }
    let tmp = dir.join(tmp_name);
    let res = (|| {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &dst)
    })();
    if let Err(e) = res {
        if e.kind() != io::ErrorKind::AlreadyExists {
            let _ = fs::remove_file(&tmp);
        }
        return Err(e);
    }
    if let Ok(d) = File::open(&dir) {
        let _ = d.sync_all();
    }
    Ok(dst)
}

/// Test probe: does the filesystem holding `dir` treat canonically equivalent
/// names as one file (macOS APFS: an NFD file answers to its NFC name), or is
/// it byte-exact (Linux ext4/btrfs/tmpfs: two different files)? Creates and
/// removes one probe file in `dir`.
#[cfg(test)]
pub(crate) fn normalization_insensitive(dir: &Path) -> bool {
    let tag = std::process::id();
    let nfd = dir.join(format!(".osd-nfprobe-{tag}-e\u{301}"));
    fs::write(&nfd, b"").unwrap();
    let hit = dir.join(format!(".osd-nfprobe-{tag}-\u{e9}")).exists();
    fs::remove_file(&nfd).unwrap();
    hit
}

/// Test helper: the entry names of `dir` exactly as stored (raw bytes), sorted.
#[cfg(test)]
pub(crate) fn stored_names(dir: &Path) -> Vec<std::ffi::OsString> {
    let mut v: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    v.sort();
    v
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("osd-histvfs-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn symlinked_parent_is_refused_for_read_write() {
        let t = tmpdir("parent");
        let vault = t.join("vault");
        let outside = t.join("outside");
        fs::create_dir_all(&vault).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.md"), b"outside").unwrap();
        symlink(&outside, vault.join("d")).unwrap();
        assert!(read_regular(&vault, "d/secret.md", 1 << 20).is_err());
        assert!(write_atomic(&vault, "d/new.md", b"x", ".osy-tmp-1").is_err());
        assert!(!outside.join("new.md").exists(), "nothing written outside the vault");
        assert!(outside.join("secret.md").exists());
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn final_symlink_is_not_read_and_write_replaces_the_link() {
        let t = tmpdir("final");
        let vault = t.join("vault");
        fs::create_dir_all(&vault).unwrap();
        let outside = t.join("outside.md");
        fs::write(&outside, b"outside").unwrap();
        symlink(&outside, vault.join("l.md")).unwrap();
        assert!(matches!(read_regular(&vault, "l.md", 100).unwrap(), Found::NotRegular));
        write_atomic(&vault, "l.md", b"new", ".osy-tmp-2").unwrap();
        assert_eq!(fs::read(&outside).unwrap(), b"outside", "link target untouched");
        assert!(fs::symlink_metadata(vault.join("l.md")).unwrap().is_file());
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn existing_temp_entry_is_never_reused() {
        let t = tmpdir("tmp");
        let vault = t.join("vault");
        fs::create_dir_all(&vault).unwrap();
        let outside = t.join("victim");
        fs::write(&outside, b"victim").unwrap();
        symlink(&outside, vault.join(".osy-tmp-3")).unwrap();
        assert!(write_atomic(&vault, "a.md", b"x", ".osy-tmp-3").is_err());
        assert_eq!(fs::read(&outside).unwrap(), b"victim");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn creates_parents_and_reads_back_with_limit() {
        let t = tmpdir("ok");
        let vault = t.join("vault");
        fs::create_dir_all(&vault).unwrap();
        write_atomic(&vault, "a/b/c.md", b"hello", ".osy-tmp-4").unwrap();
        assert!(matches!(read_regular(&vault, "a/b/c.md", 5).unwrap(), Found::Bytes(b, _) if b == b"hello"));
        assert!(matches!(read_regular(&vault, "a/b/c.md", 4).unwrap(), Found::TooLarge(5)));
        assert!(matches!(read_regular(&vault, "a/x/c.md", 5).unwrap(), Found::Missing));
        assert!(read_regular(&vault, "../c.md", 5).is_err());
        let _ = fs::remove_dir_all(&t);
    }

    /// FR-STORE-04: an NFC key reaches the NFD file on disk (read AND
    /// restore write go to the existing file, no NFC twin is created); a key
    /// with no equivalent on disk is created with its own (NFC) spelling.
    #[test]
    fn nfc_key_reaches_an_nfd_name_on_disk() {
        let t = tmpdir("nfd");
        let vault = t.join("vault");
        let (nfd_dir, nfd) = ("Re\u{301}s", "Cafe\u{301}.md");
        fs::create_dir_all(vault.join(nfd_dir)).unwrap();
        fs::write(vault.join(nfd_dir).join(nfd), b"nfd").unwrap();
        let key = "R\u{e9}s/Caf\u{e9}.md";
        assert!(matches!(read_regular(&vault, key, 100).unwrap(), Found::Bytes(b, _) if b == b"nfd"));
        write_atomic(&vault, key, b"restored", ".osy-tmp-5").unwrap();
        assert_eq!(fs::read(vault.join(nfd_dir).join(nfd)).unwrap(), b"restored");
        let names: Vec<_> = fs::read_dir(vault.join(nfd_dir)).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names.len(), 1, "no NFC twin next to the NFD file: {names:?}");
        // the restore kept the file's own (NFD) spelling, folder and file
        assert_eq!(stored_names(&vault), [std::ffi::OsString::from(nfd_dir)]);
        assert_eq!(stored_names(&vault.join(nfd_dir)), [std::ffi::OsString::from(nfd)]);
        if normalization_insensitive(&vault) {
            // macOS APFS: "R\u{e9}s" IS the NFD folder (one name, one file), so it
            // exists; the stored listings above prove no NFC twin was created
            assert!(vault.join("R\u{e9}s").is_dir());
        } else {
            // byte-exact filesystem (Linux): the NFC spelling is a different, absent name
            assert!(!vault.join("R\u{e9}s").exists());
        }
        write_atomic(&vault, "Na\u{ef}ve.md", b"new", ".osy-tmp-6").unwrap();
        assert!(vault.join("Na\u{ef}ve.md").is_file(), "no equivalent on disk: created NFC");
        let _ = fs::remove_dir_all(&t);
    }

    /// #250 (read250-rec): the leaf is opened through vaultfs: swapped for a FIFO or a
    /// symlink right after the lstat, it is refused (an Err, in bounded time), never read
    #[test]
    fn a_leaf_swapped_after_the_lstat_is_refused_not_followed() {
        use std::os::unix::ffi::OsStrExt;
        let t = tmpdir("swap");
        let vault = t.join("vault");
        fs::create_dir_all(&vault).unwrap();
        fs::write(t.join("secret.md"), b"outside").unwrap();
        for (i, to_fifo) in [true, false].into_iter().enumerate() {
            let name = format!("n{i}.md");
            let leaf = vault.join(&name);
            fs::write(&leaf, b"mine").unwrap();
            let (v, l, s) = (vault.clone(), leaf.clone(), t.join("secret.md"));
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut done = false;
                crate::vaultfs::set_hook(Some(Box::new(move |at| {
                    if at == "open_read:checked" && !done {
                        done = true;
                        fs::remove_file(&l).unwrap();
                        if to_fifo {
                            let c = std::ffi::CString::new(l.as_os_str().as_bytes()).unwrap();
                            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
                        } else {
                            symlink(&s, &l).unwrap();
                        }
                    }
                })));
                let r = read_regular(&v, &name, 1 << 20);
                crate::vaultfs::set_hook(None);
                let _ = tx.send(r.map(|f| matches!(f, Found::Bytes(..))));
            });
            let r = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("read_regular must not hang on a FIFO");
            assert!(r.is_err(), "fifo={to_fifo}: the swapped leaf must be refused: {r:?}");
        }
        assert!(matches!(read_regular(&vault, "n0.md", 1 << 20).unwrap(), Found::NotRegular), "the FIFO itself is not regular");
        let _ = fs::remove_dir_all(&t);
    }
}
