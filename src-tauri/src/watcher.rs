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
use opensidian_lib::comments::index::is_comment_file;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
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
    /// agent access provenance feed (mcp-design §11.6 / §11.9): (note, text the
    /// index had before, text now) of the added / modified notes, filled only by
    /// `reconcile_with(.., feed: true)` within FEED_MAX_*; never sent to the UI
    #[serde(skip)]
    pub texts: Vec<Fed>,
    /// #781: index names of the notes whose comments another program changed, sorted. A
    /// comment file is never in the lists above. Sent as an event of its own
    /// (`comments-changed`), so the UI does not redraw the file tree for it
    #[serde(skip)]
    pub comments: Vec<String>,
    /// Bases P2 (§4.5): non-note files (`.base`, attachments), vault paths
    /// WITH the extension — kept out of the note lists above on purpose
    pub files: FileChange,
}

/// one note change for the agent provenance feed: (note, before, after);
/// before = None for a note the index did not have (a new file)
pub type Fed = (String, Option<String>, String);

/// the feed's bound per tick: a git checkout of thousands of notes must not
/// turn the tick into a copy of the vault. Notes past it are simply not fed
/// (agent access then diffs them lazily, from what it saw last, as before);
/// a note over FEED_NOTE_MAX bytes (agent access does not read it either,
/// mcp/host.rs READ_CAP) is never fed
pub const FEED_MAX_NOTES: usize = 64;
pub const FEED_MAX_BYTES: usize = 16 * 1024 * 1024;
pub const FEED_NOTE_MAX: usize = 8 * 1024 * 1024;

impl Change {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.modified.is_empty() && self.renamed.is_empty() && self.files.is_empty()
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

/// #781: comment files one tick changed, and the notes they were on before
#[derive(Default)]
struct Touched {
    files: Vec<String>,
    notes: BTreeSet<String>,
}

impl Touched {
    /// the notes, asked after the whole tick is in the index: a note may arrive with its comments
    fn notes(mut self, ix: &Index) -> Vec<String> {
        self.notes.extend(self.files.iter().filter_map(|n| ix.comment_note(n)).map(str::to_string));
        self.notes.into_iter().collect()
    }
}

/// #781: `n` is a comment file, or was one: put `now` (None = it is gone) into the index.
/// False = it is a note, nothing done. In `c` a comment file only shows when a note
/// became one or the other way round.
fn comment_file(ix: &mut Index, n: &str, now: Option<&str>, t: &mut Touched, c: &mut Change) -> bool {
    let was = ix.comments().text(n).is_some();
    let is = now.is_some_and(|s| is_comment_file(n, s));
    if !was && !is {
        return false;
    }
    t.notes.extend(ix.comment_note(n).map(str::to_string));
    t.files.push(n.to_string());
    if is && ix.content(n).is_some() {
        c.removed.push(n.to_string());
    }
    match now {
        Some(s) => ix.upsert(n, s),
        None => ix.remove(n),
    }
    if !is && now.is_some() {
        c.added.push(n.to_string());
    }
    true
}

/// disk -> index: apply the fingerprint diff by content. Caller holds the
/// index lock for the whole call, so a concurrent write_note (which writes +
/// upserts under that same lock) is either fully before or fully after us.
pub fn reconcile(root: &Path, d: &Diff, ix: &mut Index) -> Change {
    reconcile_with(root, d, ix, false)
}

/// `reconcile`, and with `feed` also the before/after texts of every external
/// add/modify (Change::texts) for agent access. The "before" is the INDEX's
/// copy, read here before upsert replaces it: it is in RAM, it is exactly the
/// version the app last had (our own writes upsert it under this same lock, so
/// they never show up as a change at all), and it costs one copy. File
/// recovery's latest snapshot was the other candidate, but it is a disk read
/// per note, and it only exists for notes with history (the plugin can be off).
pub fn reconcile_with(root: &Path, d: &Diff, ix: &mut Index, feed: bool) -> Change {
    let mut c = Change::default();
    let mut budget = (if feed { FEED_MAX_NOTES } else { 0 }, FEED_MAX_BYTES);
    let mut keep = |c: &mut Change, n: &str, before: Option<&str>, after: &str| {
        let size = before.map_or(0, str::len) + after.len();
        if budget.0 == 0 || size > budget.1 || before.map_or(0, str::len).max(after.len()) > FEED_NOTE_MAX {
            return;
        }
        budget = (budget.0 - 1, budget.1 - size);
        c.texts.push((n.to_string(), before.map(str::to_string), after.to_string()));
    };
    // #250: one vault fd per tick; every note is read by the no-follow fd walk
    // with the note cap on the opened fd. A note (or a parent) swapped for a
    // symlink after snapshot() is refused and skipped, like an unreadable one
    let vfs = crate::vaultfs::Vault::open(root).ok();
    let read = |n: &str| vfs.as_ref()?.read_string(Path::new(&format!("{n}.md")), crate::index::MAX_NOTE_BYTES).ok();
    let mut touched = Touched::default();
    for n in &d.modified {
        let Some(s) = read(n) else { continue };
        if ix.text(n) == Some(s.as_str()) {
            continue; // own write (or a touch): index already has these bytes
        }
        if comment_file(ix, n, Some(s.as_str()), &mut touched, &mut c) {
            continue;
        }
        keep(&mut c, n, ix.content(n), &s);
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
        if ix.text(n) == Some(s.as_str()) {
            continue; // our own create/rename target
        }
        if comment_file(ix, n, Some(s.as_str()), &mut touched, &mut c) {
            continue;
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
        keep(&mut c, n, ix.content(n), s);
        ix.upsert(n, s);
        c.added.push(n.clone());
    }
    for n in &d.removed {
        comment_file(ix, n, None, &mut touched, &mut c);
    }
    for n in &removed {
        ix.remove(n);
    }
    c.removed.append(&mut removed);
    c.comments = touched.notes(ix);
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
    let gone: Vec<String> = d.added.iter().filter(|n| ix.text(n).is_none()).cloned().collect();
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
    let ghosts: Vec<String> = ix
        .names()
        .iter()
        .filter(|n| !cur.contains_key(n.as_str()) && is_gone(&note_file(root, n)))
        .cloned()
        .collect();
    for g in &ghosts {
        ix.remove(g);
    }
    ghosts
}

/// #781: the same for comment files. Returns the notes they were on.
pub fn sweep_comment_ghosts(root: &Path, cur: &Snapshot, ix: &mut Index) -> Vec<String> {
    let ghosts: Vec<String> = ix.comments().names().filter(|n| !cur.contains_key(*n) && is_gone(&note_file(root, n))).map(str::to_string).collect();
    let mut notes = BTreeSet::new();
    for g in &ghosts {
        notes.extend(ix.comment_note(g).map(str::to_string));
        ix.remove(g);
    }
    notes.into_iter().collect()
}

/// lstat says it does not exist. Any other error (a folder made unreadable) is no answer:
/// removing the note would close its tab while the file is still there.
fn is_gone(p: &Path) -> bool {
    matches!(fs::symlink_metadata(p), Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory))
}

/* ---------- THE WALK GATE (pf-index, #474): walk only when the vault moved ----------
   A tick used to walk the whole vault (one lstat per note) every TICK_MS even when
   nothing had changed: O(notes) per second, forever — ~4% of a core at 2k notes,
   ~37% at 30k (debug build), all of it on idle ticks. On Linux an inotify watch per
   vault folder now says WHETHER anything happened; the tick itself is unchanged and
   still decides WHAT happened by walking, so the S1 guard, reconcile, ghosts and file
   history see exactly the walks they saw before, just not the idle ones.
   A tick walks when:
     * the gate is new or bound to another root (watches added BEFORE that walk, so a
       change lands either in the walk or in an event),
     * any event arrived for a non-dot name since the last tick (a new folder gets its
       watches before the walk that lists it), or the queue overflowed (re-armed),
     * every SAFETY_TICKS idle ticks (a filesystem that does not deliver inotify,
       e.g. a network mount, still converges),
     * the S1 test hook is configured (its phases arm it on idle ticks), or
       inotify is unavailable (other OSes, watch limit hit): plain polling as before.
   What an idle tick used to retry for free (an added note whose read failed, see
   forget_unread) is retried by the event that changes it (chmod = IN_ATTRIB, a
   truncate = IN_MODIFY) or at the latest by the safety walk. */
pub const SAFETY_TICKS: u32 = 30;

thread_local! {
    static GATE: std::cell::RefCell<Gate> = std::cell::RefCell::new(Gate::default());
}

/// does this tick have to walk `root`? (the watcher thread's gate)
pub fn gate_wants_walk(root: &Path) -> bool {
    partial_spec().is_some() || GATE.with(|g| g.borrow_mut().wants_walk(root))
}

#[derive(Default)]
pub struct Gate {
    root: Option<std::path::PathBuf>,
    #[cfg(target_os = "linux")]
    ino: Option<ino::Ino>,
    idle: u32,
}

impl Gate {
    pub fn wants_walk(&mut self, root: &Path) -> bool {
        if self.root.as_deref() != Some(root) {
            self.root = Some(root.to_path_buf());
            self.arm(root);
            return true;
        }
        if self.events(root) {
            self.idle = 0;
            return true;
        }
        self.idle += 1;
        if self.idle >= SAFETY_TICKS {
            self.idle = 0;
            return true;
        }
        false
    }

    #[cfg(target_os = "linux")]
    fn arm(&mut self, root: &Path) {
        self.ino = ino::Ino::watch(root);
        self.idle = 0;
    }
    #[cfg(not(target_os = "linux"))]
    fn arm(&mut self, _root: &Path) {}

    /// true = something moved (or the gate cannot tell: polling)
    #[cfg(target_os = "linux")]
    fn events(&mut self, root: &Path) -> bool {
        let Some(i) = self.ino.as_mut() else { return true };
        match i.drain() {
            Some(moved) => moved,
            None => {
                self.arm(root); // overflow / root gone: re-watch, then walk
                true
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    fn events(&mut self, _root: &Path) -> bool {
        true
    }
}

#[cfg(target_os = "linux")]
mod ino {
    use std::collections::HashMap;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    const MASK: u32 = libc::IN_CREATE
        | libc::IN_DELETE
        | libc::IN_MODIFY
        | libc::IN_ATTRIB
        | libc::IN_CLOSE_WRITE
        | libc::IN_MOVED_FROM
        | libc::IN_MOVED_TO
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF
        | libc::IN_ONLYDIR
        | libc::IN_DONT_FOLLOW;

    /// one inotify fd, one watch per non-dot, non-symlink vault folder
    pub struct Ino {
        fd: i32,
        root_wd: i32,
        dirs: HashMap<i32, PathBuf>,
    }

    impl Drop for Ino {
        fn drop(&mut self) {
            unsafe { libc::close(self.fd) };
        }
    }

    impl Ino {
        /// None = cannot watch (no inotify, limit hit): the caller polls
        pub fn watch(root: &Path) -> Option<Ino> {
            let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
            if fd < 0 {
                return None;
            }
            let mut i = Ino { fd, root_wd: -1, dirs: HashMap::new() };
            i.root_wd = i.add(root).filter(|&wd| wd >= 0)?;
            i.add_tree(root)?;
            Some(i)
        }

        /// Some(wd); Some(-1) = the folder is already gone or is not a real folder (a
        /// symlink: IN_DONT_FOLLOW|IN_ONLYDIR refuse it) — its parent's watch reports
        /// that; None = cannot watch (watch limit hit, ...)
        fn add(&mut self, dir: &Path) -> Option<i32> {
            let c = CString::new(dir.as_os_str().as_bytes()).ok()?;
            let wd = unsafe { libc::inotify_add_watch(self.fd, c.as_ptr(), MASK) };
            if wd < 0 {
                let e = std::io::Error::last_os_error().raw_os_error();
                return matches!(e, Some(libc::ENOENT) | Some(libc::ENOTDIR)).then_some(-1);
            }
            self.dirs.insert(wd, dir.to_path_buf());
            Some(wd)
        }

        /// every folder under `dir` the note walk would enter (index::walk's filter)
        fn add_tree(&mut self, dir: &Path) -> Option<()> {
            let mut ok = true;
            crate::vaultfs::walk_tree(dir, usize::MAX, |e, _| {
                let enter = !e.name.as_bytes().starts_with(b".") && e.ft.is_some_and(|t| t.is_dir() && !t.is_symlink());
                if enter && ok {
                    ok = self.add(&e.path).is_some();
                }
                enter && ok
            });
            ok.then_some(())
        }

        /// read every queued event. Some(true) = a non-dot name moved, Some(false) =
        /// nothing did, None = overflow / root gone / a new folder could not be watched
        pub fn drain(&mut self) -> Option<bool> {
            let mut moved = false;
            let mut buf = [0u8; 8192];
            let hdr = std::mem::size_of::<libc::inotify_event>();
            loop {
                let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
                if n <= 0 {
                    return Some(moved); // EAGAIN: queue empty
                }
                let mut off = 0usize;
                while off + hdr <= n as usize {
                    let ev: libc::inotify_event = unsafe { std::ptr::read_unaligned(buf.as_ptr().add(off).cast()) };
                    let name = &buf[off + hdr..off + hdr + ev.len as usize];
                    let name = &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())];
                    off += hdr + ev.len as usize;
                    if ev.mask & libc::IN_Q_OVERFLOW != 0 || (ev.wd == self.root_wd && ev.mask & (libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_IGNORED) != 0) {
                        return None;
                    }
                    if ev.mask & libc::IN_IGNORED != 0 {
                        self.dirs.remove(&ev.wd);
                        continue;
                    }
                    if name.is_empty() || name.starts_with(b".") {
                        continue; // a folder's own attrib / a dot entry: not a vault member
                    }
                    moved = true;
                    if ev.mask & libc::IN_ISDIR == 0 {
                        continue;
                    }
                    // a folder moved in or out: the wd -> path map may be stale, re-watch it all
                    if ev.mask & (libc::IN_MOVED_FROM | libc::IN_MOVED_TO) != 0 {
                        return None;
                    }
                    // a new folder: watch it (and whatever already landed in it) before the walk
                    if ev.mask & libc::IN_CREATE != 0 {
                        let Some(parent) = self.dirs.get(&ev.wd).cloned() else { return None };
                        let sub = parent.join(std::ffi::OsStr::from_bytes(name));
                        match self.add(&sub) {
                            None => return None,
                            Some(-1) => {} // gone again / a symlink: nothing to watch
                            Some(_) => self.add_tree(&sub)?,
                        }
                    }
                }
            }
        }
    }
}


/* ---------- Bases P2 (SPEC §4.5): the files that are not notes ----------
   A base lists every vault file (`file.ext`, `file.size`, attachments), and
   an open `.base` must re-apply an external write of itself (§3 D-5). The
   note snapshot above is keyed by note name and feeds the Index; the other
   files get their own stat-only snapshot keyed by vault path WITH the
   extension, so nothing that reads `Change.added/removed/modified` as note
   names ever sees an attachment. Same walk policy as the note walk (vaultfs,
   no symlinks, dot entries skipped); the fingerprint comes from fstatat on
   the held parent (p_stat), no bytes are read. A rename is paired only when
   it is unambiguous: one removed and one added path with the same extension,
   size and mtime (a rename keeps both) — otherwise delete + create. */

/// (mtime ms, size) of one non-note file
pub type OtherMeta = (i64, u64);
/// vault path (with extension) -> fingerprint
pub type Others = BTreeMap<String, OtherMeta>;

/// non-note file changes of one tick, vault paths WITH the extension
#[derive(Debug, Default, PartialEq, Clone, Serialize)]
pub struct FileChange {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub modified: Vec<String>,
    pub renamed: Vec<(String, String)>,
}

impl FileChange {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.modified.is_empty() && self.renamed.is_empty()
    }
}

/// the per-tick walk bound (a vault bigger than this is listed only this far)
pub const OTHERS_MAX: usize = 200_000;

/// every non-note regular file of the vault, stat only
pub fn others(root: &Path) -> Others {
    let mut out = Others::new();
    let Ok(v) = crate::vaultfs::Vault::open(root) else { return out };
    let mut rels: Vec<String> = Vec::new();
    crate::vaultfs::walk_tree(root, usize::MAX, |e, _| {
        if rels.len() >= OTHERS_MAX {
            return false;
        }
        let Some(name) = e.name.to_str() else { return false };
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
        if t.is_file() && !name.ends_with(".md") && e.rel.to_str().is_some() {
            rels.push(crate::vaultfs::rel_slash(&e.rel));
        }
        false
    });
    for r in rels {
        if let Ok(st) = v.p_stat(Path::new(&r)) {
            if st.kind == "file" {
                out.insert(r, (st.mtime_ms, st.size));
            }
        }
    }
    out
}

fn ext_of(p: &str) -> &str {
    let leaf = p.rsplit('/').next().unwrap_or(p);
    leaf.rsplit_once('.').map(|(_, e)| e).unwrap_or("")
}

/// pure diff of two non-note snapshots (names sorted), with the
/// unambiguous rename pairing described above
pub fn others_diff(prev: &Others, cur: &Others) -> FileChange {
    let mut c = FileChange::default();
    for (p, m) in cur {
        match prev.get(p) {
            None => c.added.push(p.clone()),
            Some(pm) if pm != m => c.modified.push(p.clone()),
            _ => {}
        }
    }
    c.removed = prev.keys().filter(|p| !cur.contains_key(*p)).cloned().collect();
    if c.added.is_empty() || c.removed.is_empty() {
        return c; // nothing to pair
    }
    // #775: one pass per list. A folder of 20,000 images that moves is 20,000 of each, and
    // this used to compare every added name with every other added and removed one
    let key = |p: &str, m: &OtherMeta| (ext_of(p).to_ascii_lowercase(), *m);
    let pairs: Vec<(String, String)> = {
        let mut by: HashMap<_, (Vec<&String>, usize)> = HashMap::new();
        for r in &c.removed {
            by.entry(key(r, &prev[r])).or_default().0.push(r);
        }
        for a in &c.added {
            by.entry(key(a, &cur[a])).or_default().1 += 1;
        }
        let old_of = |a: &String| match by.get(&key(a, &cur[a])) {
            Some((olds, 1)) if olds.len() == 1 => Some((olds[0].clone(), a.clone())),
            _ => None,
        };
        c.added.iter().filter_map(old_of).collect()
    };
    {
        let olds: HashSet<&String> = pairs.iter().map(|(o, _)| o).collect();
        let news: HashSet<&String> = pairs.iter().map(|(_, n)| n).collect();
        c.removed.retain(|r| !olds.contains(r));
        c.added.retain(|a| !news.contains(a));
    }
    c.renamed = pairs;
    c
}

/// one tick's non-note change for `root`, against the baseline this process
/// keeps per vault root (the first call for a root seeds it silently)
pub fn others_tick(root: &Path) -> FileChange {
    let mut cur = others(root);
    let mut b = OTHERS_BASE.lock().unwrap_or_else(|e| e.into_inner());
    let c = match b.get(root) {
        Some((prev, _)) => {
            let mut c = others_diff(prev, &cur);
            // THE S1 GUARD for these files too: a removal is a claim about the disk
            // (a removed open .base empties its leaf), so a claimed one is stat'ed
            let vfs = crate::vaultfs::Vault::open(root).ok();
            let alive = |p: &str| vfs.as_ref().and_then(|v| v.p_stat(Path::new(p)).ok()).filter(|s| s.kind == "file").map(|s| (s.mtime_ms, s.size));
            let mut healed = Vec::new();
            for r in c.removed.iter().chain(c.renamed.iter().map(|(o, _)| o)) {
                if let Some(m) = alive(r) {
                    cur.insert(r.clone(), m);
                    healed.push(r.clone());
                }
            }
            if !healed.is_empty() {
                c.removed.retain(|r| !healed.contains(r));
                let (gone, kept): (Vec<_>, Vec<_>) = c.renamed.drain(..).partition(|(o, _)| healed.contains(o));
                c.renamed = kept;
                c.added.extend(gone.into_iter().map(|(_, n)| n));
                c.added.sort();
                for r in &healed {
                    if prev.get(r) != cur.get(r) {
                        c.modified.push(r.clone());
                    }
                }
                c.modified.sort();
            }
            c
        }
        None => {
            if b.len() >= 8 {
                b.clear();
            }
            FileChange::default()
        }
    };
    b.insert(root.to_path_buf(), (cur, true));
    c
}

/// vault root -> (its files at the last walk, true = the index has not followed that walk yet)
static OTHERS_BASE: std::sync::Mutex<BTreeMap<std::path::PathBuf, (Others, bool)>> = std::sync::Mutex::new(BTreeMap::new());

/// #775: the index's image list (`list_images`: the explorer's image and PDF rows, embeds)
/// follows the last walk of `others_tick`, before the UI hears of the change, so its refresh
/// reads the new list. What the list learned and no change names (see index::follow_files)
/// is added to `c`, or the UI would not refresh for it. Once per walk; free when there was none.
pub fn images_follow(root: &Path, index: &std::sync::Mutex<Index>, c: &mut FileChange) {
    let mut b = OTHERS_BASE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((files, due)) = b.get_mut(root) {
        follow_walk(root, files, due, index, c);
    }
}

fn follow_walk(root: &Path, files: &Others, due: &mut bool, index: &std::sync::Mutex<Index>, c: &mut FileChange) {
    if !*due {
        return;
    }
    // the vault could not be opened: the walk stays due, the next tick tries again
    let Ok(vfs) = crate::vaultfs::Vault::open(root) else { return };
    *due = false;
    let on_disk = |p: &str| vfs.p_stat(Path::new(p)).is_ok_and(|s| s.kind == "file");
    let (joined, left) = crate::index::follow_files(index, files.keys(), on_disk);
    if joined.is_empty() && left.is_empty() {
        return;
    }
    let known: HashSet<String> = c.added.iter().chain(&c.removed).chain(c.renamed.iter().flat_map(|(o, n)| [o, n])).cloned().collect();
    c.added.extend(joined.into_iter().filter(|p| !known.contains(p)));
    c.removed.extend(left.into_iter().filter(|p| !known.contains(p)));
    c.added.sort();
    c.removed.sort();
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

    /// #775 (review): a walk that could not be followed, because the vault did not open at
    /// that moment, is followed by a later tick, also when no new walk comes
    #[test]
    fn a_walk_stays_due_while_the_vault_does_not_open() {
        let a = tmp("staysdue");
        let away = a.with_extension("away");
        let _ = fs::remove_dir_all(&away);
        let index = std::sync::Mutex::new(Index::build(&a));
        let images = || index.lock().unwrap().images().to_vec();
        fs::write(a.join("new.png"), b"x").unwrap();
        let (files, mut due, mut c) = (others(&a), true, FileChange::default());
        fs::rename(&a, &away).unwrap();
        follow_walk(&a, &files, &mut due, &index, &mut c);
        assert!(due, "the walk was dropped");
        assert!(images().is_empty() && c.added.is_empty());
        fs::rename(&away, &a).unwrap();
        follow_walk(&a, &files, &mut due, &index, &mut c);
        assert!(!due);
        assert_eq!(c.added, ["new.png"]);
        assert_eq!(images(), ["new.png"]);
        let _ = fs::remove_dir_all(&a);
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

    /// agent access feed: the text BEFORE an external change is the index's copy, taken
    /// before upsert replaces it; own writes are not in it; nothing kept unless asked,
    /// and never serialized to the UI
    #[test]
    fn feed_keeps_before_and_after_of_external_changes_only() {
        let root = tmp("feed");
        w(&root, "A", "alpha\n");
        w(&root, "B", "beta\n");
        let (mut ix, mut ix2) = (Index::build(&root), Index::build(&root));
        let s0 = snapshot(&root);
        std::thread::sleep(Duration::from_millis(20));
        w(&root, "A", "alpha outside\n");
        w(&root, "B", "beta own\n");
        ix.upsert("B", "beta own\n"); // our own write
        ix2.upsert("B", "beta own\n");
        w(&root, "C", "new\n");
        let d = diff(&s0, &snapshot(&root));
        assert!(reconcile(&root, &d, &mut ix2).texts.is_empty(), "not kept unless asked");
        let c = reconcile_with(&root, &d, &mut ix, true);
        assert_eq!(c.texts, vec![
            ("A".to_string(), Some("alpha\n".to_string()), "alpha outside\n".to_string()),
            ("C".to_string(), None, "new\n".to_string()),
        ]);
        assert!(!serde_json::to_string(&c).unwrap().contains("texts"), "not sent to the UI");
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

    /* pf-index: THE WALK GATE. An idle vault is not walked; every kind of
       outside change (edit, create, delete, chmod, a new folder and a note in
       it, a folder renamed) asks for exactly the walk the old poller took. */
    #[cfg(target_os = "linux")]
    #[test]
    fn gate_walks_only_after_a_vault_event() {
        let root = tmp("gate");
        w(&root, "a", "a\n");
        w(&root, "sub/b", "b\n");
        let mut g = Gate::default();
        assert!(g.wants_walk(&root), "the first tick walks (and watches first)");
        let idle = |g: &mut Gate, why: &str| assert!(!g.wants_walk(&root), "idle tick walked: {why}");
        idle(&mut g, "nothing happened");
        idle(&mut g, "nothing happened, twice");
        let steps: Vec<(&str, Box<dyn Fn()>)> = vec![
            ("edit", Box::new(|| fs::write(note_file(&root, "a"), "a2\n").unwrap())),
            ("deep create", Box::new(|| w(&root, "sub/c", "c\n"))),
            ("delete", Box::new(|| fs::remove_file(note_file(&root, "sub/c")).unwrap())),
            ("chmod", Box::new(|| {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(note_file(&root, "a"), fs::Permissions::from_mode(0o600)).unwrap()
            })),
            ("new folder", Box::new(|| fs::create_dir_all(root.join("new/deeper")).unwrap())),
            ("note in the new folder", Box::new(|| w(&root, "new/deeper/d", "d\n"))),
            ("folder renamed", Box::new(|| fs::rename(root.join("new"), root.join("moved")).unwrap())),
            ("note in the renamed folder", Box::new(|| w(&root, "moved/deeper/e", "e\n"))),
        ];
        for (why, act) in &steps {
            act();
            assert!(g.wants_walk(&root), "{why}: no walk");
            idle(&mut g, why);
        }
        // a dot entry (.obsidian, an editor's swap file) is not a vault member
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join(".obsidian/workspace.json"), "{}").unwrap();
        fs::write(root.join(".a.md.swp"), "x").unwrap();
        idle(&mut g, "dot entries only");
        // the safety walk: a filesystem without events still converges
        let walks = (0..SAFETY_TICKS).filter(|_| g.wants_walk(&root)).count();
        assert_eq!(walks, 1, "one safety walk per {SAFETY_TICKS} idle ticks");
        // another root: re-watched and walked
        let other = tmp("gate2");
        assert!(g.wants_walk(&other), "a new root walks");
        assert!(!g.wants_walk(&other));
        let _ = (fs::remove_dir_all(&root), fs::remove_dir_all(&other));
    }

    /// Bases P2 §4.5: the non-note diff pairs a rename only when unambiguous
    #[test]
    fn bases_others_diff_pairs_only_unambiguous_renames() {
        let o = |v: &[(&str, i64, u64)]| -> Others { v.iter().map(|(p, t, l)| (p.to_string(), (*t, *l))).collect() };
        let prev = o(&[("a.base", 1, 10), ("keep.png", 2, 5), ("edit.pdf", 3, 9)]);
        let cur = o(&[("b/a.base", 1, 10), ("keep.png", 2, 5), ("edit.pdf", 4, 9)]);
        let c = others_diff(&prev, &cur);
        assert_eq!(c.renamed, vec![("a.base".to_string(), "b/a.base".to_string())]);
        assert_eq!(c.modified, ["edit.pdf"]);
        assert!(c.added.is_empty() && c.removed.is_empty());
        // two candidates with the same fingerprint: delete + create, no guess
        let prev = o(&[("x.base", 1, 10), ("y.base", 1, 10)]);
        let cur = o(&[("z.base", 1, 10)]);
        let c = others_diff(&prev, &cur);
        assert!(c.renamed.is_empty(), "{c:?}");
        assert_eq!((c.added.len(), c.removed.len()), (1, 2));
        // a different extension is never the same file
        let c = others_diff(&o(&[("x.base", 1, 10)]), &o(&[("x.png", 1, 10)]));
        assert!(c.renamed.is_empty() && c.added == ["x.png"] && c.removed == ["x.base"]);
        // a pair next to files that do not pair keeps both lists in order (#775)
        let c = others_diff(&o(&[("a.png", 1, 1), ("b.png", 2, 2), ("c.png", 3, 3)]), &o(&[("d.png", 4, 4), ("e.png", 2, 2), ("f.png", 5, 5)]));
        assert_eq!(c.renamed, vec![("b.png".to_string(), "e.png".to_string())]);
        assert!(c.added == ["d.png", "f.png"] && c.removed == ["a.png", "c.png"], "{c:?}");
        // #775: a folder of 20,000 images that moves is one pass, not 20,000 x 20,000 compares
        let many = |d: &str| -> Others { (0..20_000).map(|i| (format!("{d}/{i:05}.png"), (i, 9))).collect() };
        let (prev, cur) = (many("old"), many("new"));
        let t = std::time::Instant::now();
        let c = others_diff(&prev, &cur);
        assert!(c.renamed.len() == 20_000 && c.added.is_empty() && c.removed.is_empty());
        assert!(t.elapsed() < Duration::from_secs(10), "20,000 moved files took {:?}", t.elapsed());
        // notes are not listed at all; a dot folder neither
        let root = tmp("others");
        fs::write(root.join("n.md"), "x").unwrap();
        fs::write(root.join("sub/v.base"), "views: []\n").unwrap();
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join(".obsidian/app.json"), "{}").unwrap();
        let s = others(&root);
        assert_eq!(s.keys().collect::<Vec<_>>(), ["sub/v.base"]);
        let _ = fs::remove_dir_all(&root);
    }
}
