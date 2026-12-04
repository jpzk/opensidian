// SPDX-License-Identifier: GPL-3.0-or-later
//! R11 external edits: std-only vault watcher. A background thread walks the
//! vault every TICK, snapshots (mtime, len) per note and diffs against the
//! previous snapshot. Candidates are then RECONCILED against the in-RAM Index
//! (index.rs) by content while holding the index lock: a file whose bytes
//! already equal the index is one of our own writes (write_note upserts the
//! index under the same lock before the lock is released) and produces no
//! event; anything else updates the index and is reported. A removed+added
//! pair with identical content is reported as a rename ONLY when the pairing
//! is unambiguous (one candidate on each side, non-blank bytes); otherwise it
//! is delete+create, because a guessed rename retitles one tab and closes
//! another with nothing behind the choice (Obsidian treats a rename as
//! delete+create too — the UI does the same, the pair is just not
//! double-counted). A claimed REMOVAL is never believed on the walk's word:
//! the tick re-walks and stats it (heal_short_walk), because a short walk and
//! a mass delete are the same Diff.
//! Frontend receives one tauri event `vault-changed` per tick with changes.
use crate::index::{notes_of, Index};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::SystemTime;

pub const TICK_MS: u64 = 1000;

/// (mtime, len) — cheap change fingerprint; content decides in reconcile
pub type Meta = (SystemTime, u64);
pub type Snapshot = BTreeMap<String, Meta>;

#[derive(Debug, Default, PartialEq, Clone, Serialize)]
pub struct Diff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub modified: Vec<String>,
}

#[derive(Debug, Default, PartialEq, Clone, Serialize)]
pub struct Change {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub modified: Vec<String>,
    /// (old, new) pairs — excluded from added/removed
    pub renamed: Vec<(String, String)>,
}

impl Change {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.modified.is_empty() && self.renamed.is_empty()
    }
}

pub fn note_file(root: &Path, name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("{}.md", root.join(name).display()))
}

/* ---------- TEST-ONLY HOOK: a walk that comes back PARTIAL (suspect S1) ----
   S1 is "a partial vault walk read as a mass delete": one tick's walk returns
   a SUBSET of the notes that are on disk (an interrupted read_dir, a vault on
   a slow/remounting filesystem, a directory replaced under us), diff() reads
   every missing name as a removal, and the UI closes those tabs. The mechanism
   is real but not reproducible on demand from outside the process, so the
   harness needs a way to make ONE tick lie — and only one.

   WHAT THE HOOK CANNOT DO, by construction (assume someone will try to use it
   to buy a green):
     * it can only REMOVE names from the snapshot it is handed. It cannot add a
       name, change a fingerprint, touch the Index or write to the vault — so
       it can manufacture a spurious DELETE (the bug) and nothing else.
     * it needs BOTH halves: PARTIAL_ENV set at launch AND the arm file present
       on disk at tick time. No env -> one OnceLock read per tick, no syscall.
     * it is ONE-SHOT: the arming tick consumes (removes) the arm file, so a
       test that arms it once cannot leave the watcher permanently blind. The
       next tick walks normally, which is exactly the S1 shape we must survive.
     * it is invisible to the fix: it lies INSIDE snapshot(), so the sanity
       guard above it sees a genuinely short walk and cannot special-case it. */
/// env that arms the partial-walk hook: "<arm-file>" or "<arm-file>=<keep>"
pub const PARTIAL_ENV: &str = "OPENSIDIAN_TEST_PARTIAL_WALK";
/// how many notes a partial walk keeps when the spec does not say
pub const PARTIAL_KEEP_DEFAULT: usize = 1;

/// PURE (takes the spec, reads nothing): "<path>" | "<path>=<keep>" ->
/// (arm file, keep). Empty path, empty or non-numeric keep -> None (hook off).
pub fn parse_partial(spec: Option<&str>) -> Option<(std::path::PathBuf, usize)> {
    let s = spec.map(str::trim).filter(|s| !s.is_empty())?;
    let (path, keep) = match s.rsplit_once('=') {
        Some((p, k)) => (p.trim(), k.trim().parse::<usize>().ok()?),
        None => (s, PARTIAL_KEEP_DEFAULT),
    };
    if path.is_empty() {
        return None;
    }
    Some((std::path::PathBuf::from(path), keep))
}

/// PURE: the subset a partial walk would have returned — the first `keep`
/// names in walk (BTreeMap) order. keep >= len is a no-op (not a partial walk).
pub fn partial_take(snap: Snapshot, keep: usize) -> Snapshot {
    snap.into_iter().take(keep).collect()
}

/// this process's arming spec (env read once)
fn partial_spec() -> Option<&'static (std::path::PathBuf, usize)> {
    static P: std::sync::OnceLock<Option<(std::path::PathBuf, usize)>> = std::sync::OnceLock::new();
    P.get_or_init(|| parse_partial(std::env::var(PARTIAL_ENV).ok().as_deref())).as_ref()
}

/// Is the hook armed for THIS tick? Consumes the arm file so it fires once.
/// Returns the number of notes the lying walk keeps.
fn partial_armed() -> Option<usize> {
    let (f, keep) = partial_spec()?;
    if fs::remove_file(f).is_ok() {
        eprintln!("[tabclose] PARTIAL_WALK ARMED file={} keep={keep} (test hook, one tick)", f.display());
        return Some(*keep);
    }
    None
}

/// one walk + one stat per note (no reads). S2: lstat — walk already skipped
/// symlinks, a link swapped in between walk and stat must not be followed
pub fn snapshot(root: &Path) -> Snapshot {
    let mut out = Snapshot::new();
    for n in notes_of(root) {
        if let Ok(m) = fs::symlink_metadata(note_file(root, &n)) {
            if m.is_symlink() {
                continue;
            }
            let t = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            out.insert(n, (t, m.len()));
        }
    }
    match partial_armed() {
        Some(keep) => {
            let short = partial_take(out, keep);
            eprintln!("[tabclose] PARTIAL_WALK FIRED kept={} names={:?}", short.len(), short.keys().collect::<Vec<_>>());
            short
        }
        None => out,
    }
}

/* ---------- THE S1 GUARD: a removal is a claim about the DISK ----------
   diff() is set math on two walks, and it cannot tell "this note was deleted"
   from "this walk failed to list it" — the pure test s1_partial_walk_reads_as_
   a_mass_delete proves those two are the SAME Diff. So the tick does not act
   on the claim; it CHECKS it, with the one syscall that can settle it: stat
   the file the walk stopped mentioning. A name still on disk was never
   removed, it was missed, and the fix is to put it back into the baseline
   rather than to tell the UI four notes just vanished (which closes four
   tabs, one of them being typed into — the F-class report).

   symlink_metadata, not exists(): snapshot() deliberately skips symlinks, so a
   note REPLACED by a symlink leaves the snapshot. That is not a deletion —
   the bytes are still there under a link we refuse to follow — and closing the
   tab would be the same data-loss move. `heal` therefore treats "any dir entry
   is there" as "not removed" and lets the next honest walk decide.

   Cost: one lstat per CLAIMED removal, on ticks that claim one. A steady-state
   tick claims none and pays nothing. */
pub fn heal_short_walk(root: &Path, prev: &Snapshot, cur: &mut Snapshot, d: &mut Diff) -> Vec<String> {
    let mut healed: Vec<String> = Vec::new();
    for n in &d.removed {
        let meta = match fs::symlink_metadata(note_file(root, n)) {
            // put the name back into the baseline with a TRUTHFUL fingerprint, so
            // the next tick neither re-reports it as added nor misses a real edit
            Ok(m) => (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len()),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => continue, // really gone
            // PR #33 review: an lstat refused (a folder made unreadable) says nothing about the note, as in
            // sweep_ghosts: it keeps its previous baseline entry, so it is not reported removed (its tab stays)
            // and a later tick looks again
            Err(_) => match prev.get(n) {
                Some(m) => *m,
                None => continue,
            },
        };
        cur.insert(n.clone(), meta);
        healed.push(n.clone());
    }
    if !healed.is_empty() {
        d.removed.retain(|n| !healed.contains(n));
    }
    healed
}

/// FR-STORE-33: a healed name (still on disk, but the walk stopped listing it —
/// e.g. a note grown past MAX_NOTE_BYTES) whose truthful fingerprint differs from
/// the baseline was CHANGED on disk. The index/UI never see such a note, but file
/// recovery must still snapshot it (stock has no size cap). Pure; names sorted.
pub fn healed_changed(prev: &Snapshot, cur: &Snapshot, healed: &[String]) -> Vec<String> {
    let mut v: Vec<String> = healed.iter().filter(|n| cur.get(*n).is_some_and(|m| prev.get(*n) != Some(m))).cloned().collect();
    v.sort();
    v
}

/// pure set diff on fingerprints: names sorted (BTreeMap order)
pub fn diff(prev: &Snapshot, cur: &Snapshot) -> Diff {
    let mut d = Diff::default();
    for (n, m) in cur {
        match prev.get(n) {
            None => d.added.push(n.clone()),
            Some(pm) if pm != m => d.modified.push(n.clone()),
            _ => {}
        }
    }
    for n in prev.keys() {
        if !cur.contains_key(n) {
            d.removed.push(n.clone());
        }
    }
    d
}

/// disk -> index: apply the fingerprint diff by content. Caller holds the
/// index lock for the whole call, so a concurrent write_note (which writes +
/// upserts under that same lock) is either fully before or fully after us.
pub fn reconcile(root: &Path, d: &Diff, ix: &mut Index) -> Change {
    let mut c = Change::default();
    // #250: one vault fd per tick; every note is read by the no-follow fd walk
    // with the note cap on the opened fd. A note (or a parent) swapped for a
    // symlink after snapshot() is refused and skipped, like an unreadable one
    let vfs = crate::vaultfs::Vault::open(root).ok();
    let read = |n: &str| vfs.as_ref()?.read_string(Path::new(&format!("{n}.md")), crate::index::MAX_NOTE_BYTES).ok();
    for n in &d.modified {
        let Some(s) = read(n) else { continue };
        if ix.content(n) == Some(s.as_str()) {
            continue; // own write (or a touch): index already has these bytes
        }
        ix.upsert(n, &s);
        c.modified.push(n.clone());
    }
    let mut removed: Vec<String> = d.removed.iter().filter(|n| ix.content(n).is_some()).cloned().collect();
    // each added file is read ONCE — the pairing below has to know whether a
    // second new note carries the same bytes, and re-reading to find out is
    // how a "cheap" guard becomes an extra read per added note per tick
    let adds: Vec<(String, String)> = d
        .added
        .iter()
        .filter_map(|n| read(n).map(|s| (n.clone(), s)))
        .collect();
    for (n, s) in &adds {
        if ix.content(n) == Some(s.as_str()) {
            continue; // our own create/rename target
        }
        /* RENAME PAIRING MUST BE UNAMBIGUOUS (S2). Content is the only link we
           have between a vanished name and a new one, so it must actually
           IDENTIFY: exactly one removed note carrying these bytes, exactly one
           added note carrying them, and the bytes must say something. Two
           empty notes are byte-identical, which is why the old
           `position(...)` picked the pair by BTreeMap order and the UI then
           retitled one tab and CLOSED another with no fact behind either
           (test s2_identical_empty_notes_pair_as_the_wrong_rename).
           When the evidence is ambiguous we report delete+create — the honest
           shape, and the one the UI already rescues bytes on — instead of
           guessing a rename that renames the wrong note. */
        let cands: Vec<usize> = (0..removed.len()).filter(|&i| ix.content(&removed[i]) == Some(s.as_str())).collect();
        let twins = adds.iter().filter(|(_, o)| o == s).count();
        if cands.len() == 1 && twins == 1 && !s.trim().is_empty() {
            let old = removed.remove(cands[0]);
            ix.remove(&old);
            ix.upsert(n, s);
            c.renamed.push((old, n.clone()));
            continue;
        }
        ix.upsert(n, s);
        c.added.push(n.clone());
    }
    for n in &removed {
        ix.remove(n);
    }
    c.removed = removed;
    c
}

/// #289 review (CodeAnt): an ADDED note whose read failed in `reconcile` (refused by the
/// no-follow fd read, over the cap, unreadable) is not in the Index. Left in the snapshot
/// that becomes the next baseline, it would never be "added" again: a later edit is only
/// "modified" (which the UI's file model ignores for a file it does not have), and a note
/// made readable again without a new mtime/size (chmod) would never appear at all. So it
/// is taken out of `cur`: the next tick sees it as added and reads it again.
/// Caller holds the index lock (the same one reconcile ran under).
pub fn forget_unread(d: &Diff, ix: &Index, cur: &mut Snapshot) -> Vec<String> {
    let gone: Vec<String> = d.added.iter().filter(|n| ix.content(n).is_none()).cloned().collect();
    for n in &gone {
        cur.remove(n);
    }
    gone
}

/* ---------- GHOSTS: our own create, deleted from outside before a walk saw it ----------
   create_note / write_note put a new note into the Index under the index lock.
   If something outside removes it (an `rm -rf` of the folder the app just made)
   BEFORE the next tick walks the vault, the file is in neither the previous
   walk nor this one: diff() reports nothing, reconcile() never runs, and the
   note lives on in the Index and in the UI's file model until a restart. The
   UI then treats the file as present, e.g. a canvas card shows it as a note
   card instead of the missing-file card (media CVR-B-063, flaky because it
   depends on whether a tick lands between the create and the rm).
   So the tick also asks the Index: a name it holds that this walk did not
   list AND that lstat cannot find is gone, and is reported as removed.
   Caller holds the index lock. A note created after the walk is on disk, so
   lstat finds it and it is kept; a short walk (S1) is healed the same way.
   Cost: one map lookup per Index name per tick (the walk itself lstats every
   note). Not a length compare: the walk can list a name the Index lacks (an
   outside add whose read failed in reconcile), so equal counts do not mean
   equal sets and a ghost hid behind it for good. */
pub fn sweep_ghosts(root: &Path, cur: &Snapshot, ix: &mut Index) -> Vec<String> {
    // gone = lstat says it does not exist; any other error (a folder made unreadable) keeps the note, whose
    // removal would close its tab while the file is still there
    let gone = |p: &Path| {
        matches!(fs::symlink_metadata(p), Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory))
    };
    let ghosts: Vec<String> = ix
        .names()
        .iter()
        .filter(|n| !cur.contains_key(n.as_str()) && gone(&note_file(root, n)))
        .cloned()
        .collect();
    for g in &ghosts {
        ix.remove(g);
    }
    ghosts
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn meta(t: u64, len: u64) -> Meta {
        (SystemTime::UNIX_EPOCH + Duration::from_secs(t), len)
    }
    fn snap(v: &[(&str, u64, u64)]) -> Snapshot {
        v.iter().map(|(n, t, l)| (n.to_string(), meta(*t, *l))).collect()
    }
    fn tmp(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("opensidian-watch-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(p.join("sub")).unwrap();
        p
    }
    fn w(root: &Path, n: &str, s: &str) {
        fs::write(note_file(root, n), s).unwrap();
    }

    #[test]
    fn diff_added_removed_modified_unchanged() {
        let prev = snap(&[("A", 1, 10), ("B", 1, 5), ("C", 2, 7), ("sub/D", 3, 1)]);
        let cur = snap(&[("A", 1, 10), ("B", 4, 5), ("C", 2, 9), ("E", 5, 2)]);
        let d = diff(&prev, &cur);
        assert_eq!(d.added, vec!["E"]);
        assert_eq!(d.removed, vec!["sub/D"]);
        assert_eq!(d.modified, vec!["B", "C"]); // mtime-only and len-only both count
        assert_eq!(diff(&cur, &cur), Diff::default());
    }

    /// GHOSTS (media CVR-B-063): our create, then an external rm -rf of its
    /// folder, both between two walks. The walks agree (nothing to diff), so
    /// only the Index can say the note is gone.
    #[cfg(unix)]
    #[test]
    fn own_create_deleted_outside_before_a_walk_is_reported_removed() {
        let root = tmp("ghost");
        w(&root, "A", "alpha\n");
        let mut ix = Index::build(&root);
        let s0 = snapshot(&root);
        fs::create_dir_all(root.join("Nope")).unwrap();
        w(&root, "Nope/missing", "");
        ix.upsert("Nope/missing", ""); // create_note: disk + index under the lock
        fs::remove_dir_all(root.join("Nope")).unwrap(); // the outside rm -rf, before any walk
        let s1 = snapshot(&root);
        assert_eq!(diff(&s0, &s1), Diff::default(), "the walks alone see nothing");
        assert_eq!(sweep_ghosts(&root, &s1, &mut ix), vec!["Nope/missing".to_string()]);
        assert_eq!(ix.content("Nope/missing"), None);
        assert_eq!(ix.content("A"), Some("alpha\n"));
        // a note created after the walk is on disk: not a ghost
        w(&root, "B", "b\n");
        ix.upsert("B", "b\n");
        assert!(sweep_ghosts(&root, &s1, &mut ix).is_empty());
        assert_eq!(ix.content("B"), Some("b\n"));
        // steady state: nothing to sweep
        let s2 = snapshot(&root);
        assert!(sweep_ghosts(&root, &s2, &mut ix).is_empty());
        // the walk lists an outside note the Index lacks while one of ours is gone: same COUNT, different names
        fs::create_dir_all(root.join("Nope")).unwrap();
        w(&root, "Nope/ours", "");
        ix.upsert("Nope/ours", "");
        fs::remove_dir_all(root.join("Nope")).unwrap();
        w(&root, "Outside", "o\n");
        let s3 = snapshot(&root);
        assert_eq!(s3.len(), ix.len());
        assert_eq!(sweep_ghosts(&root, &s3, &mut ix), vec!["Nope/ours".to_string()]);
        // a folder made unreadable from outside: the walk cannot list the note and lstat is refused, not
        // NotFound, so the note is kept (root ignores the mode bits: nothing to check then)
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(root.join("Locked")).unwrap();
        w(&root, "Locked/n", "");
        ix.upsert("Locked/n", "");
        fs::set_permissions(root.join("Locked"), fs::Permissions::from_mode(0o000)).unwrap();
        if fs::symlink_metadata(note_file(&root, "Locked/n")).is_err() {
            let s4 = snapshot(&root);
            assert!(!s4.contains_key("Locked/n"));
            assert!(sweep_ghosts(&root, &s4, &mut ix).is_empty());
            assert_eq!(ix.content("Locked/n"), Some(""));
        }
        fs::set_permissions(root.join("Locked"), fs::Permissions::from_mode(0o755)).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn own_write_ignored_external_edit_reported() {
        let root = tmp("own");
        w(&root, "A", "alpha\n");
        w(&root, "B", "beta [[A]]\n");
        let mut ix = Index::build(&root);
        let s0 = snapshot(&root);
        // our own write path: index upsert + disk write (same bytes)
        std::thread::sleep(Duration::from_millis(20));
        w(&root, "A", "alpha own\n");
        ix.upsert("A", "alpha own\n");
        let s1 = snapshot(&root);
        let d = diff(&s0, &s1);
        assert_eq!(d.modified, vec!["A"]); // fingerprint moved...
        assert!(reconcile(&root, &d, &mut ix).is_empty()); // ...but content == index: silent
        // external edit: bytes differ from the index -> modified + index updated
        std::thread::sleep(Duration::from_millis(20));
        w(&root, "A", "alpha ext [[B]]\n");
        let s2 = snapshot(&root);
        let c = reconcile(&root, &diff(&s1, &s2), &mut ix);
        assert_eq!(c.modified, vec!["A"]);
        assert_eq!(ix.content("A"), Some("alpha ext [[B]]\n"));
        assert_eq!(ix.backlinks("B"), vec!["A"]); // edges follow the external edit
        let _ = fs::remove_dir_all(&root);
    }

    /// S1, the pure half: a walk that comes back SHORT is indistinguishable,
    /// at the diff, from someone deleting every note it failed to list. That
    /// set math is unchanged by the fix — what changed is that the tick no
    /// longer BELIEVES it: heal_short_walk stats every claimed removal and
    /// puts back the ones still on disk. Pre-fix behaviour (reconcile really
    /// dropped all four from the Index) is preserved in
    /// docs/watcher-tests/RESULT-2026-09-19.log, the RED side of item 5.
    #[test]
    fn s1_partial_walk_reads_as_a_mass_delete() {
        let root = tmp("partial");
        for n in ["A", "B", "C", "sub/D", "sub/E"] {
            w(&root, n, &format!("body of {n}\n"));
        }
        let full = snapshot(&root);
        assert_eq!(full.len(), 5);
        // the lying walk: read_dir gave us the first entry and stopped
        let short = partial_take(full.clone(), 1);
        assert_eq!(short.keys().cloned().collect::<Vec<_>>(), ["A"]);
        let mut d = diff(&full, &short);
        assert_eq!(d.removed, ["B", "C", "sub/D", "sub/E"]); // four notes "deleted"
        assert!(d.added.is_empty() && d.modified.is_empty());
        // THE GUARD: four claims, four files on disk, zero removals survive —
        // and the baseline gets the missed names back with real fingerprints
        let mut cur = short.clone();
        let healed = heal_short_walk(&root, &full, &mut cur, &mut d);
        assert_eq!(healed, ["B", "C", "sub/D", "sub/E"]);
        assert!(d.removed.is_empty());
        assert_eq!(cur.keys().cloned().collect::<Vec<_>>(), full.keys().cloned().collect::<Vec<_>>());
        assert_eq!(cur, full); // fingerprints too: the re-stat is not a placeholder
        // and the index keeps every note: nothing to close, nothing to lose
        let mut ix = Index::build(&root);
        let c = reconcile(&root, &d, &mut ix);
        assert!(c.is_empty());
        assert_eq!(ix.names(), ["A", "B", "C", "sub/D", "sub/E"]);
        assert_eq!(notes_of(&root).len(), 5);
        // a REAL delete still gets through the guard — it is a confirmation,
        // not a veto: the file is gone, the removal stands, the tab closes
        fs::remove_file(note_file(&root, "B")).unwrap();
        let after = snapshot(&root);
        let mut d2 = diff(&full, &after);
        assert_eq!(d2.removed, ["B"]);
        let mut cur2 = after.clone();
        assert!(heal_short_walk(&root, &full, &mut cur2, &mut d2).is_empty());
        assert_eq!(d2.removed, ["B"]);
        assert_eq!(reconcile(&root, &d2, &mut ix).removed, ["B"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// the hook's spec parser and its one-shot arming. No env -> no hook.
    #[test]
    fn s1_hook_parses_and_fires_exactly_once() {
        assert_eq!(parse_partial(None), None);
        assert_eq!(parse_partial(Some("   ")), None);
        assert_eq!(parse_partial(Some("=3")), None); // no path
        assert_eq!(parse_partial(Some("/t/arm=x")), None); // keep must be a number
        let pb = |s: &str| std::path::PathBuf::from(s);
        assert_eq!(parse_partial(Some("/t/arm")), Some((pb("/t/arm"), PARTIAL_KEEP_DEFAULT)));
        assert_eq!(parse_partial(Some(" /t/arm=2 ")), Some((pb("/t/arm"), 2)));
        // keep >= len is not a partial walk at all
        let root = tmp("hook");
        for n in ["A", "B"] {
            w(&root, n, "x\n");
        }
        let full = snapshot(&root);
        assert_eq!(partial_take(full.clone(), 9), full);
        assert!(partial_take(full, 0).is_empty()); // a walk that listed nothing
        // arming is a file, and the tick that sees it CONSUMES it
        let arm = root.join("arm");
        fs::write(&arm, b"").unwrap();
        assert!(arm.exists());
        // (the env is read once per process, so this half checks the file half)
        assert!(fs::remove_file(&arm).is_ok());
        assert!(fs::remove_file(&arm).is_err()); // second tick: not armed
        let _ = fs::remove_dir_all(&root);
    }

    /// S2: rename pairing is by CONTENT, and empty notes are all the same
    /// bytes. Before the fix, deleting one empty note and creating another
    /// reported a rename between two notes with nothing to do with each other
    /// (the pair picked by BTreeMap order) and the UI retitled one tab and
    /// closed a different one. After the fix an ambiguous pairing is reported
    /// as what it provably is: delete + create.
    #[test]
    fn s2_identical_empty_notes_pair_as_the_wrong_rename() {
        let root = tmp("ambig");
        w(&root, "Empty One", "");
        w(&root, "Empty Two", "");
        w(&root, "Typed", "words\n");
        let mut ix = Index::build(&root);
        let s0 = snapshot(&root);
        // an editor's save dance on ONE of them: remove both empties, add a new
        // empty note. Every candidate has identical (zero) bytes.
        fs::remove_file(note_file(&root, "Empty One")).unwrap();
        fs::remove_file(note_file(&root, "Empty Two")).unwrap();
        w(&root, "Fresh", "");
        let s1 = snapshot(&root);
        let d = diff(&s0, &s1);
        assert_eq!(d.removed, ["Empty One", "Empty Two"]);
        assert_eq!(d.added, ["Fresh"]);
        let c = reconcile(&root, &d, &mut ix);
        // NO GUESS: blank bytes identify nothing, so nothing is paired
        assert!(c.renamed.is_empty());
        assert_eq!(c.added, ["Fresh"]);
        assert_eq!(c.removed, ["Empty One", "Empty Two"]);
        assert_eq!(ix.names(), ["Fresh", "Typed"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// The other half of the S2 rule, and the reason it is not "never pair":
    /// ONE removed note and ONE added note carrying the same NON-BLANK bytes
    /// is still a rename (external_create_delete_rename covers the mv case).
    /// Two added twins, or two removed twins, are not.
    #[test]
    fn s2_pairing_is_unambiguous_or_it_is_delete_plus_create() {
        let root = tmp("ambig2");
        w(&root, "One", "same body\n");
        w(&root, "Two", "same body\n");
        let mut ix = Index::build(&root);
        let s0 = snapshot(&root);
        // TWO removed candidates with identical bytes, one new name: which of
        // the two was renamed is not knowable, so neither is claimed
        fs::remove_file(note_file(&root, "One")).unwrap();
        fs::remove_file(note_file(&root, "Two")).unwrap();
        w(&root, "New", "same body\n");
        let s1 = snapshot(&root);
        let c = reconcile(&root, &diff(&s0, &s1), &mut ix);
        assert!(c.renamed.is_empty());
        assert_eq!(c.added, ["New"]);
        assert_eq!(c.removed, ["One", "Two"]);
        // and the mirror case: one removed, TWO added twins
        let mut ix2 = Index::build(&root); // {New}
        let s2 = snapshot(&root);
        fs::remove_file(note_file(&root, "New")).unwrap();
        w(&root, "Copy A", "same body\n");
        w(&root, "Copy B", "same body\n");
        let s3 = snapshot(&root);
        let c2 = reconcile(&root, &diff(&s2, &s3), &mut ix2);
        assert!(c2.renamed.is_empty());
        assert_eq!(c2.added, ["Copy A", "Copy B"]);
        assert_eq!(c2.removed, ["New"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// heal_short_walk is the guard the tick leans on, so it is tested on its
    /// own terms: a name really gone stays removed, a name still on disk is
    /// healed back into the baseline, and a note replaced by a SYMLINK counts
    /// as still there (snapshot skips symlinks — dropping the tab because we
    /// refuse to follow a link would lose the buffer for nothing).
    #[cfg(unix)]
    #[test]
    fn heal_short_walk_confirms_every_claimed_removal() {
        let root = tmp("heal");
        w(&root, "Gone", "x\n");
        w(&root, "Here", "y\n");
        w(&root, "Linked", "z\n");
        let full = snapshot(&root);
        fs::remove_file(note_file(&root, "Gone")).unwrap();
        fs::remove_file(note_file(&root, "Linked")).unwrap();
        std::os::unix::fs::symlink(note_file(&root, "Here"), note_file(&root, "Linked")).unwrap();
        // the walk claims all three (Here was simply missed)
        let mut d = Diff { removed: vec!["Gone".into(), "Here".into(), "Linked".into()], ..Diff::default() };
        let mut cur = Snapshot::new();
        let healed = heal_short_walk(&root, &full, &mut cur, &mut d);
        assert_eq!(healed, ["Here", "Linked"]);
        assert_eq!(d.removed, ["Gone"]);
        assert_eq!(cur.keys().cloned().collect::<Vec<_>>(), ["Here", "Linked"]);
        assert_eq!(cur.get("Here"), full.get("Here")); // truthful fingerprint
        let _ = fs::remove_dir_all(&root);
    }

    /// PR #33 review: a note whose folder became unreadable is neither listed
    /// by the walk nor lstat-able, and the refusal is not NotFound: the claimed
    /// removal is withdrawn and the note keeps its PREVIOUS fingerprint, so the
    /// tick reconciles no removal (its tab stays) and the next tick retries.
    /// Root ignores the mode bits: then the lstat succeeds and there is nothing
    /// to check.
    #[cfg(unix)]
    #[test]
    fn heal_short_walk_keeps_a_note_it_cannot_stat() {
        use std::os::unix::fs::PermissionsExt;
        let root = tmp("healperm");
        w(&root, "A", "a\n");
        fs::create_dir_all(root.join("Locked")).unwrap();
        w(&root, "Locked/n", "n\n");
        let full = snapshot(&root);
        let mut ix = Index::build(&root);
        fs::set_permissions(root.join("Locked"), fs::Permissions::from_mode(0o000)).unwrap();
        if fs::symlink_metadata(note_file(&root, "Locked/n")).is_err() {
            let mut cur = snapshot(&root);
            assert!(!cur.contains_key("Locked/n"));
            let mut d = diff(&full, &cur);
            assert_eq!(d.removed, ["Locked/n"]);
            let healed = heal_short_walk(&root, &full, &mut cur, &mut d);
            assert_eq!(healed, ["Locked/n"]);
            assert!(d.removed.is_empty());
            assert_eq!(cur.get("Locked/n"), full.get("Locked/n")); // the previous entry, not a placeholder
            assert!(reconcile(&root, &d, &mut ix).is_empty());
            assert_eq!(ix.names(), ["A", "Locked/n"]);
            // a note the previous snapshot never had is not invented
            let mut d2 = Diff { removed: vec!["Locked/other".into()], ..Diff::default() };
            assert!(heal_short_walk(&root, &full, &mut cur, &mut d2).is_empty());
            assert_eq!(d2.removed, ["Locked/other"]);
        }
        fs::set_permissions(root.join("Locked"), fs::Permissions::from_mode(0o755)).unwrap();
        // readable again: the next walk agrees with the kept baseline, no change at all
        assert_eq!(diff(&full, &snapshot(&root)), Diff::default());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn external_create_delete_rename() {
        let root = tmp("cdr");
        w(&root, "A", "alpha\n");
        let mut ix = Index::build(&root);
        let s0 = snapshot(&root);
        // create
        w(&root, "sub/New", "fresh [[A]]\n");
        let s1 = snapshot(&root);
        let c = reconcile(&root, &diff(&s0, &s1), &mut ix);
        assert_eq!(c.added, vec!["sub/New"]);
        assert_eq!(ix.names(), ["A", "sub/New"]);
        assert_eq!(ix.backlinks("A"), vec!["sub/New"]);
        // rename (mv keeps bytes): one renamed pair, nothing in added/removed
        fs::rename(note_file(&root, "sub/New"), note_file(&root, "Moved")).unwrap();
        let s2 = snapshot(&root);
        let c = reconcile(&root, &diff(&s1, &s2), &mut ix);
        assert_eq!(c.renamed, vec![("sub/New".to_string(), "Moved".to_string())]);
        assert!(c.added.is_empty() && c.removed.is_empty());
        assert_eq!(ix.names(), ["A", "Moved"]);
        assert_eq!(ix.backlinks("A"), vec!["Moved"]);
        // delete
        fs::remove_file(note_file(&root, "Moved")).unwrap();
        let s3 = snapshot(&root);
        let c = reconcile(&root, &diff(&s2, &s3), &mut ix);
        assert_eq!(c.removed, vec!["Moved"]);
        assert_eq!(ix.names(), ["A"]);
        assert!(ix.backlinks("A").is_empty());
        // own delete-equivalent: a name the index never had vanishing is silent
        let _ = fs::remove_dir_all(&root);
    }

    /// FR-STORE-33: a note that grows past the note cap leaves the walk; the S1 guard heals
    /// it back (no removal, its tab stays) and healed_changed reports it ONCE per disk change
    /// so file recovery can snapshot it; an unchanged oversized note reports nothing
    #[test]
    fn note_grown_past_the_cap_is_reported_changed_once_per_edit() {
        let root = tmp("grow33");
        w(&root, "Huge", "small\n");
        let s0 = snapshot(&root);
        let big = note_file(&root, "Huge");
        let tick = |prev: &Snapshot| {
            let mut cur = snapshot(&root);
            let mut d = diff(prev, &cur);
            let healed = heal_short_walk(&root, prev, &mut cur, &mut d);
            let ch = healed_changed(prev, &cur, &healed);
            (d, ch, cur)
        };
        fs::OpenOptions::new().write(true).open(&big).unwrap().set_len(crate::index::MAX_NOTE_BYTES + 1).unwrap();
        let (d1, ch1, s1) = tick(&s0);
        assert!(d1.removed.is_empty() && d1.modified.is_empty(), "no removal, index untouched: {d1:?}");
        assert_eq!(ch1, vec!["Huge".to_string()]);
        let (_, ch2, s2) = tick(&s1);
        assert!(ch2.is_empty(), "unchanged oversized note: nothing to snapshot: {ch2:?}");
        fs::OpenOptions::new().write(true).open(&big).unwrap().set_len(crate::index::MAX_NOTE_BYTES + 2).unwrap();
        let (_, ch3, _) = tick(&s2);
        assert_eq!(ch3, vec!["Huge".to_string()], "a later edit of the oversized note is reported again");
        let _ = fs::remove_dir_all(&root);
    }

    /// #289 review (CodeAnt): a note added while its read fails (here: over the note cap)
    /// is not in the Index; the next tick still reports it ADDED once it can be read,
    /// not "modified" for a file the UI's model does not have
    #[test]
    fn added_note_whose_read_failed_is_added_on_a_later_tick() {
        let root = tmp("unread289");
        w(&root, "A", "alpha\n");
        let mut ix = Index::build(&root);
        let tick = |prev: &Snapshot, ix: &mut Index| {
            let mut cur = snapshot(&root);
            let d = diff(prev, &cur);
            let c = reconcile(&root, &d, ix);
            forget_unread(&d, ix, &mut cur);
            (c, cur)
        };
        let s0 = snapshot(&root);
        let big = note_file(&root, "big");
        fs::OpenOptions::new().create(true).write(true).open(&big).unwrap().set_len(crate::index::MAX_NOTE_BYTES + 1).unwrap();
        let (c1, s1) = tick(&s0, &mut ix);
        assert!(!c1.added.contains(&"big".to_string()) && ix.content("big").is_none(), "an over-cap note is not read: {c1:?}");
        // it becomes readable (shrunk by whoever wrote it)
        fs::write(&big, "now readable\n").unwrap();
        let (c2, s2) = tick(&s1, &mut ix);
        assert_eq!(c2.added, vec!["big".to_string()], "{c2:?}");
        assert!(c2.modified.is_empty(), "{c2:?}");
        assert_eq!(ix.content("big"), Some("now readable\n"));
        // steady state afterwards
        let (c3, _) = tick(&s2, &mut ix);
        assert!(c3.is_empty(), "{c3:?}");
        let _ = fs::remove_dir_all(&root);
    }

    /// #289 review (CodeAnt): a note added while its read fails (here: mode 000, the open is
    /// refused; the walk and lstat still list it) is not in the Index. Once it can be read it is
    /// reported ADDED — both when only the mode is restored (mtime and size unchanged, so the
    /// fingerprint is the same: it would never be reported at all) and when it is also edited
    /// (it would be "modified", which the UI's file model ignores for a file it does not have).
    /// (root ignores the mode bits: nothing to check then, as in the GHOSTS test)
    #[test]
    #[cfg(unix)] // symlinks, FIFOs or mode bits
    fn unreadable_added_note_is_added_once_readable() {
        use std::os::unix::fs::PermissionsExt;
        let root = tmp("unread289m");
        w(&root, "A", "alpha\n");
        let mut ix = Index::build(&root);
        let tick = |prev: &Snapshot, ix: &mut Index| {
            let mut cur = snapshot(&root);
            let d = diff(prev, &cur);
            let c = reconcile(&root, &d, ix);
            forget_unread(&d, ix, &mut cur);
            (c, cur)
        };
        let s0 = snapshot(&root);
        w(&root, "edited", "draft\n");
        w(&root, "locked", "kept\n");
        for n in ["edited", "locked"] {
            fs::set_permissions(note_file(&root, n), fs::Permissions::from_mode(0o000)).unwrap();
        }
        if fs::read(note_file(&root, "locked")).is_ok() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let (c1, s1) = tick(&s0, &mut ix);
        assert!(c1.added.is_empty() && ix.content("locked").is_none() && ix.content("edited").is_none(), "an unreadable note is not read: {c1:?}");
        assert!(s1.contains_key("A"));
        // readable again: "locked" by chmod only (same fingerprint), "edited" also rewritten
        for n in ["edited", "locked"] {
            fs::set_permissions(note_file(&root, n), fs::Permissions::from_mode(0o644)).unwrap();
        }
        fs::write(note_file(&root, "edited"), "final text\n").unwrap();
        let (c2, s2) = tick(&s1, &mut ix);
        assert_eq!(c2.added, vec!["edited".to_string(), "locked".to_string()], "{c2:?}");
        assert!(c2.modified.is_empty(), "{c2:?}");
        assert_eq!(ix.content("locked"), Some("kept\n"));
        assert_eq!(ix.content("edited"), Some("final text\n"));
        // steady state afterwards
        let (c3, _) = tick(&s2, &mut ix);
        assert!(c3.is_empty(), "{c3:?}");
        let _ = fs::remove_dir_all(&root);
    }
}
