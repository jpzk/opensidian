// SPDX-License-Identifier: GPL-3.0-or-later
/* vaultbleed B — ONE BACKEND PER VAULT. A second process on a vault that is
   already open in another window must not run a second index/watcher on it.

   Mechanism: an advisory flock(2) (std File::try_lock = flock LOCK_EX|LOCK_NB
   on Linux) on a lock file keyed by the CANONICAL vault path, taken inside
   bind_vault BEFORE the root is claimed and held for the life of the process
   (the fd lives in Vault.lock; the kernel drops the lock when the process dies,
   crash included — no stale-lock cleanup, no pid files). std opens with
   O_CLOEXEC, so a window we spawn never inherits our lock.

   Behaviour on contention, chosen: REFUSE a second backend. The argv/last-vault
   boot prints "already open in another window" and exits with DUP_EXIT; a
   switch (open_vault_window replace=true) returns the same message as an Err
   and the window stays as it was. #577 "Open in New Window" (no switch) on a
   held vault RAISES the holder instead: it appends the fixed line `raise` to
   the lock file (request_raise_in) and the holder, which polls its own fd
   (raise_pending, one fstat per 250 ms), shows + focuses its window. No new
   IPC: the lock dir is already inside every sandbox's write roots, the line
   carries no data, and only this user can write the dir. Known limit, stated:
   on Wayland the compositor may refuse focus without an activation token and
   mark the window urgent instead; X11 / Windows / macOS bring it forward.

   Where the lock lives (lock_dir):
     * flatpak: $XDG_RUNTIME_DIR/app/$FLATPAK_ID/locks. Inside a sandbox
       $XDG_RUNTIME_DIR (/run/user/<uid>) is a PRIVATE tmpfs per instance, so a
       lock there would never be seen by the window flatpak-spawn starts (a new
       sandbox). $XDG_RUNTIME_DIR/app/$FLATPAK_ID is the one runtime dir flatpak
       bind-mounts from the host into EVERY instance of the app (same inode), and
       flock is per inode, so two sandboxes contend correctly.
     * otherwise: $XDG_RUNTIME_DIR/opensidian/locks (tmpfs, per user, wiped at
       logout) when XDG_RUNTIME_DIR is an absolute dir; else
       ~/.local/share/com.madewithtea.opensidian/locks. Both are inside landlock's write
       roots (/run, ~/.local/share/com.madewithtea.opensidian — sandbox.rs), so a
       confined process can take its lock.
     slim / portable / AppImage all take the non-flatpak path; a flatpak and a
     non-flatpak build on the same vault do NOT see each other (different dirs).
     Known limit, stated: a vault reached through the document portal
     (/run/flatpak/doc/...) canonicalizes to a different path than the host
     path, so it keys a different lock.

   Key: FNV-1a-64 of the canonical path bytes, hex, plus the canonical path
   written into the file for humans (`cat` tells you which vault it is). */
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// exit status of a boot that found its vault already open elsewhere
pub const DUP_EXIT: i32 = 3;
pub const DUP_MSG: &str = "already open in another window";

/// the held lock; dropping it (process exit) releases the flock
#[derive(Debug)]
pub struct VaultLock {
    f: File,
    pub path: PathBuf,
}

#[derive(Debug)]
pub enum LockErr {
    /// another process holds this vault
    Busy(PathBuf),
    Io(String),
}

impl std::fmt::Display for LockErr {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            LockErr::Busy(v) => write!(f, "{} is {DUP_MSG}", v.display()),
            LockErr::Io(e) => write!(f, "vault lock: {e}"),
        }
    }
}


impl VaultLock {
    /// item 14 (spawn.rs, the switch handshake): append `ready <token>` to the
    /// lock file through the fd this process already holds. Only the holder
    /// writes here, and acquire_in truncates, so a line from an earlier holder
    /// never survives into a new one.
    pub fn mark_ready(&self, token: &str) -> std::io::Result<()> {
        use std::io::{Seek, SeekFrom};
        let mut f = &self.f;
        f.seek(SeekFrom::End(0))?;
        f.write_all(format!("ready {token}\n").as_bytes())?;
        f.flush()
    }
}

/// has the holder of `canon`'s lock marked `token` ready? (the old window's
/// probe; a missing file / no line = not yet)
pub fn ready_in(dir: &Path, canon: &Path, token: &str) -> bool {
    if dir.as_os_str().is_empty() {
        return false;
    }
    let want = format!("ready {token}");
    fs::read_to_string(lock_file(dir, canon)).map(|s| s.lines().any(|l| l == want)).unwrap_or(false)
}


/// #577 "Open in New Window" on a vault that is already open: the one line a
/// NON-holder may append to the lock file. Fixed content, no argument: it can
/// only ask the holder to bring its own window forward. A line can never be
/// mistaken for `ready <token>` (ready_in compares whole lines) or for the
/// label (an absolute path).
pub const RAISE_LINE: &str = "raise";

/// ask the holder of `canon`'s lock to raise its window. No lock file = nobody
/// holds it: nothing is created (append without create).
pub fn request_raise_in(dir: &Path, canon: &Path) -> std::io::Result<()> {
    if dir.as_os_str().is_empty() {
        return Err(std::io::Error::other("no lock dir"));
    }
    let mut f = OpenOptions::new().append(true).open(lock_file(dir, canon))?;
    f.write_all(format!("{RAISE_LINE}\n").as_bytes())?;
    f.flush()
}

impl VaultLock {
    /// the holder's poll (one fstat; the file is read only when it grew):
    /// has a `raise` line been appended past `seen` bytes? Advances `seen`.
    pub fn raise_pending(&self, seen: &mut u64) -> bool {
        let len = match self.f.metadata() {
            Ok(m) => m.len(),
            Err(_) => return false,
        };
        if len <= *seen {
            *seen = len;
            return false;
        }
        // read the new tail through the HELD handle: no path re-open, so the lock file cannot be swapped under us
        let mut r = &self.f;
        let mut b = Vec::new();
        if r.seek(SeekFrom::Start(*seen)).and_then(|_| r.read_to_end(&mut b)).is_err() {
            return false;
        }
        *seen += b.len() as u64;
        b.split(|c| *c == b'\n').any(|l| l == RAISE_LINE.as_bytes())
    }
}

/// directory the lock files live in (pure: the caller reads the environment)
#[cfg_attr(target_os = "android", allow(dead_code))] // android: appdirs::lock_dir
pub fn lock_dir(flatpak_id: Option<OsString>, xdg_runtime: Option<OsString>, home: &Path) -> PathBuf {
    let rt = xdg_runtime.map(PathBuf::from).filter(|p| p.is_absolute());
    match (flatpak_id.filter(|s| !s.is_empty()), rt) {
        (Some(id), Some(rt)) => rt.join("app").join(id).join("locks"),
        (None, Some(rt)) if rt.is_dir() => rt.join("opensidian").join("locks"),
        _ => home.join(".local/share/com.madewithtea.opensidian/locks"),
    }
}

/// Windows: `<LocalAppData>\com.madewithtea.opensidian\locks` (no XDG / Flatpak). 09-F5: LocalAppData is
/// resolved from the TOKEN (SHGetKnownFolderPath), never from a stripped or MSYS environment;
/// `%LOCALAPPDATA%` is only a fallback when it is a drive-absolute path, and the profile chain
/// never ends in `HOME` or `.`. With nothing trustworthy the result is EMPTY, and `open` refuses
/// an empty dir, so the vault is not bound rather than locked in a tree another user can plant.
#[cfg(windows)]
pub fn user_lock_dir() -> PathBuf {
    win_local_app_data().map(|la| la.join("com.madewithtea.opensidian").join("locks")).unwrap_or_default()
}

/// the lock dir the app uses (`user_lock_dir`). #509: under `cargo test` it is a per-process
/// TEMP dir, never the per-user app dir — a test run on the machine where the app is
/// installed used to create `<APP_ID>/locks` before the first start, and the app-id migration
/// then saw the NEW dir as existing and skipped the copy. A test that needs a particular dir
/// passes it to the `*_in` / `*_locked` functions.
pub fn env_lock_dir() -> PathBuf {
    #[cfg(test)]
    {
        test_lock_dir()
    }
    #[cfg(not(test))]
    {
        user_lock_dir()
    }
}

/// #509: the `cargo test` lock dir (temp dir, per process; `open` creates it lazily)
#[cfg(test)]
pub fn test_lock_dir() -> PathBuf {
    std::env::temp_dir().join(format!("opensidian-test-locks-{}", std::process::id()))
}

#[cfg(not(windows))]
pub fn user_lock_dir() -> PathBuf {
    // goal android: <app_data_dir>/locks (appdirs.rs) — no $HOME, no XDG
    #[cfg(target_os = "android")]
    let d = crate::appdirs::lock_dir();
    #[cfg(not(target_os = "android"))]
    let d = {
        let in_flatpak = Path::new("/.flatpak-info").exists();
        let id = if in_flatpak { std::env::var_os("FLATPAK_ID") } else { None };
        let home = user_home();
        lock_dir(id, std::env::var_os("XDG_RUNTIME_DIR"), &home)
    };
    d
}

/// 09-F5: `X:\...` or `\\?\X:\...` only: no relative, root-relative (`/c/Users/x` from MSYS is
/// `C:\c\Users\x`), drive-relative (`C:x`), UNC or device form
#[cfg(windows)]
fn disk_abs(p: &Path) -> bool {
    use std::path::{Component, Prefix};
    let mut c = p.components();
    matches!(c.next(), Some(Component::Prefix(px)) if matches!(px.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && matches!(c.next(), Some(Component::RootDir))
}

#[cfg(windows)]
#[repr(C)]
#[allow(dead_code)] // read by shell32 only
struct Guid(u32, u16, u16, [u8; 8]);

#[cfg(windows)]
const FOLDERID_PROFILE: Guid = Guid(0x5E6C_858F, 0x0E22, 0x4760, [0x9A, 0xFE, 0xEA, 0x33, 0x17, 0xB6, 0x71, 0x73]);
#[cfg(windows)]
const FOLDERID_LOCAL_APP_DATA: Guid = Guid(0xF1B3_2785, 0x6FBA, 0x4FCF, [0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91]);

/// SHGetKnownFolderPath for the current token (not the environment); drive-absolute or None
#[cfg(windows)]
fn known_folder(id: &Guid) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    #[link(name = "shell32")]
    extern "system" {
        fn SHGetKnownFolderPath(id: *const Guid, flags: u32, token: *mut core::ffi::c_void, out: *mut *mut u16) -> i32;
    }
    #[link(name = "ole32")]
    extern "system" {
        fn CoTaskMemFree(p: *mut core::ffi::c_void);
    }
    let mut out: *mut u16 = std::ptr::null_mut();
    // SAFETY: id is a valid GUID, a null token = the calling thread's token, out receives a
    // CoTaskMemAlloc'd NUL-terminated string that is freed on every path (the docs require it
    // even on failure; CoTaskMemFree(null) is a no-op)
    let hr = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut out) };
    let got = if hr >= 0 && !out.is_null() {
        let mut n = 0usize;
        while unsafe { *out.add(n) } != 0 && n < 32_768 {
            n += 1;
        }
        Some(PathBuf::from(OsString::from_wide(unsafe { std::slice::from_raw_parts(out, n) })))
    } else {
        None
    };
    unsafe { CoTaskMemFree(out.cast()) };
    got.filter(|p| disk_abs(p))
}

/// 09-F5: the profile dir: token first, then `%USERPROFILE%` if drive-absolute. Never `HOME`
/// (MSYS `/c/Users/x`) and never `.` (the CWD).
#[cfg(windows)]
pub fn win_profile() -> Option<PathBuf> {
    known_folder(&FOLDERID_PROFILE).or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from).filter(|p| disk_abs(p)))
}

/// 09-F5: LocalAppData: token first, then `%LOCALAPPDATA%` if drive-absolute, then
/// `<profile>\AppData\Local`
#[cfg(windows)]
pub fn win_local_app_data() -> Option<PathBuf> {
    known_folder(&FOLDERID_LOCAL_APP_DATA)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from).filter(|p| disk_abs(p)))
        .or_else(|| win_profile().map(|h| h.join("AppData").join("Local")))
}

#[cfg(not(any(windows, target_os = "android")))]
fn user_home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/".into()))
}
fn fnv1a64(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// lock file for a CANONICAL vault path
pub fn lock_file(dir: &Path, canon: &Path) -> PathBuf {
    dir.join(format!("vault-{:016x}.lock", fnv1a64(canon.as_os_str().as_encoded_bytes())))
}

/// Non-blocking exclusive lock on the lock file. On unix that is std's flock, which is advisory: the
/// label and the `ready <token>` lines stay readable while the lock is held. Windows locks are
/// MANDATORY (std locks the whole file, so a second reader gets ERROR_LOCK_VIOLATION and the ready
/// probe could never see the line). Here the lock is one byte far past the data, so contention is
/// the same (any second handle, in this or another process, is refused) and every byte that is
/// written or read stays reachable. Released when the handle closes or the process dies.
#[cfg(unix)]
fn try_lock(f: &File) -> Result<(), fs::TryLockError> {
    f.try_lock()
}

#[cfg(windows)]
fn try_lock(f: &File) -> Result<(), fs::TryLockError> {
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        event: *mut core::ffi::c_void,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LockFileEx(h: *mut core::ffi::c_void, flags: u32, reserved: u32, lo: u32, hi: u32, ov: *mut Overlapped) -> i32;
    }
    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 1;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 2;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    // SAFETY: a valid handle of an open file; the zeroed OVERLAPPED is only read for its offset
    let mut ov: Overlapped = unsafe { std::mem::zeroed() };
    ov.offset_high = 0x4000_0000; // byte 2^62: far beyond any data this file ever holds
    let ok = unsafe { LockFileEx(f.as_raw_handle(), LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY, 0, 1, 0, &mut ov) };
    if ok != 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    if e.raw_os_error() == Some(ERROR_LOCK_VIOLATION) {
        Err(fs::TryLockError::WouldBlock)
    } else {
        Err(fs::TryLockError::Error(e))
    }
}

fn open(dir: &Path, canon: &Path) -> Result<(File, PathBuf), LockErr> {
    if dir.as_os_str().is_empty() {
        // 09-F5: env_lock_dir found no trustworthy per-user dir; never fall back to the CWD
        return Err(LockErr::Io("no per-user app-data dir for the vault lock".into()));
    }
    fs::create_dir_all(dir).map_err(|e| LockErr::Io(format!("{}: {e}", dir.display())))?;
    let lf = lock_file(dir, canon);
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lf)
        .map_err(|e| LockErr::Io(format!("{}: {e}", lf.display())))?;
    Ok((f, lf))
}

/// take the vault's lock (non-blocking). `canon` MUST be canonicalized by the
/// caller: two spellings of one directory must key one lock.
pub fn acquire_in(dir: &Path, canon: &Path) -> Result<VaultLock, LockErr> {
    let (mut f, lf) = open(dir, canon)?;
    match try_lock(&f) {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Err(LockErr::Busy(canon.to_path_buf())),
        Err(fs::TryLockError::Error(e)) => return Err(LockErr::Io(format!("{}: {e}", lf.display()))),
    }
    // label for humans; we own the lock, so nobody else writes it concurrently
    let _ = f.set_len(0).and_then(|_| f.write_all(canon.as_os_str().as_encoded_bytes())).and_then(|_| f.write_all(b"\n"));
    Ok(VaultLock { f, path: lf })
}

/// is the vault held by some OTHER open lock right now? (a probe for the UI's
/// "open in new window": refuse before spawning a child that would refuse.
/// Racy by nature; the child's own acquire stays the authority.)
pub fn held_in(dir: &Path, canon: &Path) -> bool {
    match open(dir, canon) {
        Ok((f, _)) => match try_lock(&f) {
            Ok(()) => false, // dropping f releases it again
            Err(fs::TryLockError::WouldBlock) => true,
            Err(_) => false,
        },
        Err(_) => false,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// "the lock is free again" checks retry for up to 3 s: a sibling test that
    /// spawns a process forks our WHOLE fd table, and until that child execs
    /// (O_CLOEXEC) it shares the open file description that holds the flock.
    /// Observed in the gate (262 tests in parallel). Busy assertions stay strict.
    pub(crate) fn acquire_eventually(dir: &Path, canon: &Path) -> Result<VaultLock, LockErr> {
        let t0 = std::time::Instant::now();
        loop {
            match acquire_in(dir, canon) {
                Err(LockErr::Busy(_)) if t0.elapsed().as_secs() < 3 => std::thread::sleep(std::time::Duration::from_millis(25)),
                r => return r,
            }
        }
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vlock-{tag}-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn vaultlock_second_holder_is_refused_until_the_first_drops() {
        let d = tmp("contend");
        let v = d.join("A");
        fs::create_dir_all(&v).unwrap();
        let canon = v.canonicalize().unwrap();
        let locks = d.join("locks");
        let first = acquire_in(&locks, &canon).expect("first acquire");
        // a second open file description contends exactly like a second process
        match acquire_in(&locks, &canon) {
            Err(LockErr::Busy(p)) => assert_eq!(p, canon),
            other => panic!("second acquire must be Busy, got {other:?}"),
        }
        assert!(held_in(&locks, &canon), "probe sees the held lock");
        assert!(LockErr::Busy(canon.clone()).to_string().contains(DUP_MSG));
        // a different vault is independent
        let b = d.join("B");
        fs::create_dir_all(&b).unwrap();
        let _lb = acquire_in(&locks, &b.canonicalize().unwrap()).expect("other vault is free");
        drop(first);
        let _again = acquire_eventually(&locks, &canon).expect("free again after the holder dropped");
        assert_eq!(fs::read_to_string(lock_file(&locks, &canon)).unwrap().trim_end(), canon.to_str().unwrap());
    }

    #[test]
    #[cfg(target_os = "linux")] // the holder is flock(1) from util-linux
    fn vaultlock_contention_across_processes() {
        // a real second PROCESS holds the lock: flock(1) from util-linux on the
        // same file, sleeping while we try.
        let d = tmp("proc");
        let v = d.join("A");
        fs::create_dir_all(&v).unwrap();
        let canon = v.canonicalize().unwrap();
        let locks = d.join("locks");
        fs::create_dir_all(&locks).unwrap();
        let lf = lock_file(&locks, &canon);
        let ready = d.join("ready");
        // sh takes the lock on fd 9 and EXECS sleep: the lock holder is the one
        // pid we kill (flock(1) as a parent would leave sh+sleep holding it).
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("exec 9>'{}'; flock -x 9; touch '{}'; exec sleep 30", lf.display(), ready.display()))
            .spawn()
            .expect("flock(1) present");
        let t0 = std::time::Instant::now();
        while !ready.exists() {
            assert!(t0.elapsed().as_secs() < 10, "flock child never got the lock");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let r = acquire_in(&locks, &canon);
        let _ = child.kill();
        let _ = child.wait();
        assert!(matches!(r, Err(LockErr::Busy(_))), "a lock held by another process must refuse, got {r:?}");
        acquire_eventually(&locks, &canon).expect("free once that process is gone");
    }

    #[cfg(unix)]
    #[test]
    fn vaultlock_dir_flatpak_uses_the_shared_per_app_runtime_dir() {
        let home = Path::new("/home/u");
        assert_eq!(
            lock_dir(Some("com.madewithtea.opensidian".into()), Some("/run/user/1000".into()), home),
            PathBuf::from("/run/user/1000/app/com.madewithtea.opensidian/locks")
        );
        // no usable runtime dir -> under HOME (also inside landlock's write roots)
        assert_eq!(lock_dir(None, None, home), PathBuf::from("/home/u/.local/share/com.madewithtea.opensidian/locks"));
        assert_eq!(lock_dir(None, Some("relative".into()), home), PathBuf::from("/home/u/.local/share/com.madewithtea.opensidian/locks"));
        assert_eq!(lock_dir(Some("".into()), Some("/nonexistent-rt-xyz".into()), home), PathBuf::from("/home/u/.local/share/com.madewithtea.opensidian/locks"));
        let rt = std::env::temp_dir();
        assert_eq!(lock_dir(None, Some(rt.clone().into()), home), rt.join("opensidian/locks"));
    }

    /// #509 (b): under `cargo test` every env_lock_dir() user (bind_vault, cfgstore, the boot
    /// bind) locks in a temp dir, never in the per-user `<APP_ID>` dir the app-id migration
    /// targets — on develop a test run created `<APP_ID>/locks` and the first start then
    /// skipped the migration (NewWins)
    #[test]
    fn vaultlock_tests_never_lock_in_the_per_user_app_dir() {
        let d = env_lock_dir();
        assert!(d.starts_with(std::env::temp_dir()), "test lock dir outside the temp dir: {d:?}");
        assert!(!d.components().any(|c| c.as_os_str() == crate::appid::APP_ID), "test lock dir inside an {} dir: {d:?}", crate::appid::APP_ID);
        #[cfg(not(windows))]
        assert!(!d.starts_with(user_home().join(".local/share")), "{d:?}");
        #[cfg(windows)]
        assert!(win_local_app_data().is_none_or(|la| !d.starts_with(la.join(crate::appid::APP_ID))), "{d:?}");
        let v = tmp("b509");
        let canon = fs::canonicalize(&v).unwrap();
        let l = acquire_in(&env_lock_dir(), &canon).expect("lock in the test dir");
        assert!(l.path.starts_with(std::env::temp_dir()), "{:?}", l.path);
    }

    #[test]
    fn vaultlock_two_spellings_of_one_vault_key_one_lock() {
        let d = tmp("spell");
        let v = d.join("A");
        fs::create_dir_all(&v).unwrap();
        let via_dotdot = d.join("A/../A");
        let c1 = v.canonicalize().unwrap();
        let c2 = via_dotdot.canonicalize().unwrap();
        assert_eq!(lock_file(&d, &c1), lock_file(&d, &c2));
    }

    /// item 14: the holder's `ready <token>` is what the old window waits for;
    /// a new holder starts clean (a stale ready from the previous one never
    /// matches), and only the exact token counts.
    #[test]
    fn vaultlock_ready_marker_is_per_holder_and_per_token() {
        let d = tmp("ready");
        let v = d.join("B");
        fs::create_dir_all(&v).unwrap();
        let canon = v.canonicalize().unwrap();
        let locks = d.join("locks");
        assert!(!ready_in(&locks, &canon, "t1"), "no lock file yet");
        let l = acquire_in(&locks, &canon).unwrap();
        assert!(!ready_in(&locks, &canon, "t1"));
        l.mark_ready("t1").unwrap();
        assert!(ready_in(&locks, &canon, "t1"));
        assert!(!ready_in(&locks, &canon, "t"), "prefix of the token is not the token");
        assert!(!ready_in(&locks, &canon, "t2"));
        drop(l);
        let _l2 = acquire_eventually(&locks, &canon).unwrap();
        assert!(!ready_in(&locks, &canon, "t1"), "a new holder truncates the old ready line");
    }

    /// #577: a non-holder's `raise` reaches the holder exactly once; ready lines and the label
    /// never read as a raise; a raise line never satisfies ready_in; no lock file = nothing created
    #[test]
    fn vaultlock_raise_line_reaches_the_holder_once() {
        let d = tmp("raise");
        let v = d.join("R");
        fs::create_dir_all(&v).unwrap();
        let canon = v.canonicalize().unwrap();
        let locks = d.join("locks");
        fs::create_dir_all(&locks).unwrap();
        assert!(request_raise_in(&locks, &canon).is_err(), "nobody holds it");
        assert!(!lock_file(&locks, &canon).exists(), "a raise must not create the lock file");
        let l = acquire_in(&locks, &canon).unwrap();
        let mut seen = 0u64;
        assert!(!l.raise_pending(&mut seen), "the label is not a raise");
        l.mark_ready("t1").unwrap();
        assert!(!l.raise_pending(&mut seen), "a ready line is not a raise");
        request_raise_in(&locks, &canon).unwrap();
        assert!(l.raise_pending(&mut seen));
        assert!(!l.raise_pending(&mut seen), "seen once");
        assert!(ready_in(&locks, &canon, "t1"), "the ready line survives a raise");
        assert!(!ready_in(&locks, &canon, RAISE_LINE));
        assert!(request_raise_in(Path::new(""), &canon).is_err());
    }

    /// 09-F5: only drive-absolute paths are accepted as a fallback home / app-data dir
    #[cfg(windows)]
    #[test]
    fn vaultlock_win_fallbacks_are_drive_absolute_only() {
        for ok in ["C:\\Users\\a", "c:\\", "\\\\?\\C:\\Users\\a"] {
            assert!(disk_abs(Path::new(ok)), "{ok}");
        }
        for bad in [".", "", "/c/Users/alice", "\\c\\Users\\alice", "C:Users", "Users\\a", "\\\\host\\share\\a", "\\\\?\\UNC\\host\\share", "\\\\.\\pipe\\x", "\\\\?\\GLOBALROOT\\Device\\x"] {
            assert!(!disk_abs(Path::new(bad)), "{bad}");
        }
    }

    /// 09-F5: the profile and LocalAppData come from the token: drive-absolute, and the lock dir
    /// lives under LocalAppData (never the CWD)
    #[cfg(windows)]
    #[test]
    fn vaultlock_win_dirs_come_from_known_folders() {
        let prof = known_folder(&FOLDERID_PROFILE).expect("FOLDERID_Profile");
        let la = known_folder(&FOLDERID_LOCAL_APP_DATA).expect("FOLDERID_LocalAppData");
        assert!(disk_abs(&prof) && disk_abs(&la), "{prof:?} {la:?}");
        assert_eq!(win_profile().unwrap(), prof);
        assert_eq!(win_local_app_data().unwrap(), la);
        assert_eq!(user_lock_dir(), la.join("com.madewithtea.opensidian").join("locks"));
    }

    /// 09-F5: with no trustworthy dir (empty), nothing is created or read relative to the CWD
    #[test]
    fn vaultlock_empty_dir_is_refused_not_cwd() {
        let canon = Path::new("/nonexistent-vault-empty-dir-test");
        assert!(matches!(acquire_in(Path::new(""), canon), Err(LockErr::Io(_))));
        assert!(!held_in(Path::new(""), canon));
        assert!(!ready_in(Path::new(""), canon, "t"));
        assert!(!lock_file(Path::new(""), canon).exists());
    }
}
