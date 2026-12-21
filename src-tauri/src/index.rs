// SPDX-License-Identifier: GPL-3.0-or-later
//! perf-index: in-memory vault index. Built ONCE per pick_vault/create_vault/
//! boot (one walk + one read per .md), then kept in lock-step with disk by
//! the only writer — this process (write_note / rename_note). search, graph,
//! backlinks, resolve and render_blocks serve from here: zero disk reads.
//! LATER: file watcher for external edits (docs/perf.md).
//! goal wasm item 5: the Index itself lives in opensidian-core (shared with
//! the web build); this module keeps the fd-based std::fs walk, the vault
//! root and the canvas half of the rename blast radius.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
// pure link/tag/graph logic and the index state live in opensidian-core;
// re-exported so every crate::index::* path is unchanged
pub use opensidian_core::index::{Walk, CANVAS_COUNT_MAX, EMBED_ONLY_EXTS, MAX_NOTE_BYTES};
pub use opensidian_core::links::*;

/// S5: the watcher re-walks every second — complain once per oversized path
pub fn warn_oversized(p: &Path) {
    static SEEN: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    let mut seen = SEEN.get_or_init(|| Mutex::new(HashSet::new())).lock().unwrap();
    if seen.insert(p.to_path_buf()) {
        eprintln!("opensidian: skipping {} (> {} MiB)", p.display(), MAX_NOTE_BYTES >> 20);
    }
}

/// the desktop index: the shared core index plus the vault root `build`
/// walked. Derefs to `opensidian_core::index::Index`, so every query and
/// update method is the core one.
#[derive(Debug, Default)]
pub struct Index {
    core: opensidian_core::index::Index,
    /// CVR-A-088: the vault root `build` walked, so `rename_blast` can count the
    /// canvas file cards that name the renamed note (canvases are not notes and
    /// never enter `notes`; they are read only when a rename is counted)
    root: Option<PathBuf>,
}

impl std::ops::Deref for Index {
    type Target = opensidian_core::index::Index;
    fn deref(&self) -> &Self::Target {
        &self.core
    }
}

impl std::ops::DerefMut for Index {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.core
    }
}

fn walk(dir: &Path, base: &Path, out: &mut Vec<String>, imgs: &mut Vec<String>) {
    // iterative (vaultfs::walk_tree), no depth cap as before: the note walk
    // used to recurse once per level, so a deep enough vault aborted the app
    // with a stack overflow; now its stack use is constant
    crate::vaultfs::walk_tree(dir, usize::MAX, |e, _| {
        let name = e.name.to_string_lossy().into_owned();
        if name.starts_with('.') {
            return false;
        }
        let p = &e.path;
        // S2: lstat, never follow — a symlinked dir/file is not part of the
        // vault (it would index and serve whatever it points at). #250: type
        // and size come from fstatat on the directory fd walk_tree holds
        let Some(t) = e.ft else { return false };
        if t.is_symlink() {
            return false;
        }
        if t.is_dir() {
            return true;
        }
        if !t.is_file() {
            return false;
        }
        if let Some(rel) = img_rel(p, base, &name) {
            // R29.6: image files are vault MEMBERS but never notes. They ride
            // the note walk (no second traversal, no second symlink policy) and
            // land in their own list, keyed by vault-relative path WITH the
            // extension — which is what `resolve` matches on for `![[pic.png]]`.
            imgs.push(rel);
        } else if let Some(stem) = name.strip_suffix(".md") {
            if e.len > MAX_NOTE_BYTES {
                warn_oversized(p);
                return false;
            }
            let rel = p
                .parent()
                .and_then(|d| d.strip_prefix(base).ok())
                .unwrap_or(Path::new(""));
            out.push(if rel.as_os_str().is_empty() {
                stem.to_string()
            } else {
                format!("{}/{}", crate::vaultfs::rel_slash(rel), stem)
            });
        }
        false
    })
}

/// vault-relative path of `p` when its extension is an R29.8 image or a PDF, else None
fn img_rel(p: &Path, base: &Path, name: &str) -> Option<String> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    if !IMG_EXTS.contains(&ext.as_str()) && !EMBED_ONLY_EXTS.contains(&ext.as_str()) {
        return None;
    }
    let dir = p.parent().and_then(|d| d.strip_prefix(base).ok())?;
    Some(if dir.as_os_str().is_empty() {
        name.to_string()
    } else {
        format!("{}/{name}", crate::vaultfs::rel_slash(dir))
    })
}

/// graphctx: every non-markdown vault file (attachment), vault-relative WITH the
/// extension, sorted — same dotfile + no-symlink policy as `walk`. Only the
/// filtered graph view asks, and only when an attachment can be on screen.
pub fn attachments_of(root: &Path) -> Vec<String> {
    // #250: the fd-based walk (no directory is opened by path)
    let mut out = Vec::new();
    crate::vaultfs::walk_tree(root, usize::MAX, |e, _| {
        let name = e.name.to_string_lossy();
        if name.starts_with('.') {
            return false;
        }
        let Some(t) = e.ft else { return false };
        if t.is_symlink() {
            return false;
        }
        if t.is_dir() {
            return true;
        }
        // #289 review: a regular file only — a FIFO, socket or device is no attachment node
        if t.is_file() && !name.ends_with(".md") {
            out.push(crate::vaultfs::rel_slash(&e.rel)); // '/'-separated on Windows too
        }
        false
    });
    out.sort();
    out
}

/// perfhunt P7: read + parse every note on all cores. Index::build used to
/// read and parse 50k notes one after another on one thread (boot and vault
/// switch wait for it). Same bytes per note (read_to_string, unreadable ->
/// ""), same parse; contiguous chunks keep the input order, and the caller
/// collects into the BTreeMap anyway. std::thread::scope only, no new crate.
fn read_parse_all(root: &Path, notes: Vec<String>) -> Vec<(String, NoteMeta)> {
    // #250: one vault fd for the whole build; each note is read through the
    // no-follow fd walk with the note cap on the opened fd, so a note (or a
    // parent folder) swapped for a symlink after the walk reads as ""
    let vfs = crate::vaultfs::Vault::open(root).ok();
    let vfs = &vfs;
    let one = |n: String| {
        let c = read_note_fd(vfs.as_ref(), &n);
        let m = parse(c);
        (n, m)
    };
    let k = std::thread::available_parallelism().map(|x| x.get()).unwrap_or(1).min(8);
    if k < 2 || notes.len() < 256 {
        return notes.into_iter().map(one).collect();
    }
    let per = notes.len().div_ceil(k);
    let mut chunks: Vec<Vec<String>> = Vec::with_capacity(k);
    let mut it = notes.into_iter().peekable();
    while it.peek().is_some() {
        chunks.push(it.by_ref().take(per).collect());
    }
    std::thread::scope(|s| {
        let hs: Vec<_> = chunks
            .into_iter()
            .map(|c| s.spawn(move || c.into_iter().map(one).collect::<Vec<_>>()))
            .collect();
        hs.into_iter().flat_map(|h| h.join().expect("index read worker")).collect()
    })
}

/// #250: the text of note `n` (vault-relative name without `.md`) through
/// `Vault::read_string` with MAX_NOTE_BYTES on the fd; unreadable, refused
/// (symlink / non-regular / over the cap) or not UTF-8 -> "", as before
pub fn read_note_fd(vfs: Option<&crate::vaultfs::Vault>, n: &str) -> String {
    vfs.and_then(|v| v.read_string(Path::new(&format!("{n}.md")), MAX_NOTE_BYTES).ok()).unwrap_or_default()
}

/// sorted note names under root (the one and only vault walk)
pub fn notes_of(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    walk(root, root, &mut out, &mut Vec::new());
    out.sort();
    out
}

impl Index {
    /// one walk + one read per note; links parsed once. The SAME walk yields
    /// the R29.6 image members — no second traversal, no second symlink policy.
    pub fn build(root: &Path) -> Index {
        let (mut notes, mut imgs) = (Vec::new(), Vec::new());
        walk(root, root, &mut notes, &mut imgs);
        notes.sort();
        imgs.sort();
        let core = opensidian_core::index::Index::from_parts(read_parse_all(root, notes), imgs);
        Index { core, root: Some(root.to_path_buf()) }
    }

    /// R34.3 blast radius: (links, files) that `rewrite_to` WOULD change.
    /// Counted from memory with the same matcher the rewrite uses, so the
    /// number the modal states is the number the rewrite performs. Call it
    /// BEFORE move_key (the modal quotes it after the move, but a count taken
    /// after the key moved would have to un-move it to see the old name).
    pub fn rename_blast(&self, old: &str, new: &str) -> (usize, usize) {
        let (mut links, mut files) = self.core.rename_blast_notes(old, new);
        // CVR-A-088: a canvas whose file card names the note is a file the rename
        // affects too — each such card is one link, each such canvas one file. The
        // match is the canvas relink op's: the card's "file" equals `<old>.md`.
        if let Some(root) = &self.root {
            let from = format!("{old}.md");
            let mut cvs = Vec::new();
            canvas_walk(root, &mut cvs);
            let vfs = crate::vaultfs::Vault::open(root).ok();
            for p in cvs {
                let hits = canvas_cards_naming(vfs.as_ref(), &p, &from);
                if hits > 0 {
                    links += hits;
                    files += 1;
                }
            }
        }
        (links, files)
    }
}

/// CVR-A-088: the vault's .canvas files (vault-relative), same policy as
/// `walk` — dot entries and symlinks are not part of the vault; depth-bounded
/// (directories down to depth 64 are read, as before) and iterative
/// (vaultfs::walk_tree, fd-based since #250)
fn canvas_walk(dir: &Path, out: &mut Vec<PathBuf>) {
    crate::vaultfs::walk_tree(dir, 65, |e, _| {
        if e.name.to_string_lossy().starts_with('.') {
            return false;
        }
        let Some(t) = e.ft else { return false };
        if t.is_symlink() {
            return false;
        }
        if t.is_dir() {
            return true;
        }
        if t.is_file() && e.name.to_string_lossy().ends_with(".canvas") && e.len <= CANVAS_COUNT_MAX {
            out.push(e.rel.clone());
        }
        false
    })
}

/// how many file cards of the canvas `rel` name `file`; an unreadable or
/// non-JSON-Canvas file counts 0. #250: read through the no-follow fd walk,
/// with the cap on the opened fd; the JSON match is the shared core one
fn canvas_cards_naming(vfs: Option<&crate::vaultfs::Vault>, rel: &Path, file: &str) -> usize {
    let Some(Ok(s)) = vfs.map(|v| v.read_string(rel, CANVAS_COUNT_MAX)) else { return 0 };
    opensidian_core::index::canvas_cards_naming(&s, file)
}

#[cfg(test)]
mod tests {
    /// #289 review (CodeAnt nitpick index.rs:513): only regular files are attachments —
    /// a FIFO with a non-.md name is not offered to the filtered graph as a file node
    #[test]
    #[cfg(unix)] // mkfifo
    fn attachments_are_regular_files_only() {
        let root = std::env::temp_dir().join(format!("osd-attach289-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("img.png"), b"png").unwrap();
        std::fs::write(root.join("sub/doc.pdf"), b"pdf").unwrap();
        std::fs::write(root.join("note.md"), b"n").unwrap();
        let c = std::ffi::CString::new(root.join("pipe.png").as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert_eq!(super::attachments_of(&root), vec!["img.png".to_string(), "sub/doc.pdf".to_string()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// goal excal-export (#606): an exported image is listed right after the export
    /// (list_images = the index), exactly as a fresh Index::build would list it
    #[test]
    fn learn_image_matches_a_rebuild() {
        let root = std::env::temp_dir().join(format!("osd-learn606-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("d")).unwrap();
        std::fs::write(root.join("Sketch.png"), b"png").unwrap();
        let mut ix = super::Index::build(&root);
        for (f, b) in [("Sketch 1.png", &b"png"[..]), ("d/Sketch.svg", b"<svg/>"), ("d/x.txt", b"t")] {
            std::fs::write(root.join(f), b).unwrap();
            ix.learn_image(f);
        }
        ix.learn_image("Sketch 1.png"); // idempotent
        ix.learn_image(".hidden/a.png"); // never a member
        assert_eq!(ix.images(), super::Index::build(&root).images());
        assert_eq!(ix.images(), ["Sketch 1.png", "Sketch.png", "d/Sketch.svg"]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
