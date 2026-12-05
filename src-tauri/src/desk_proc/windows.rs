// SPDX-License-Identifier: GPL-3.0-or-later
/* desk_proc (Windows backend) — the pieces of desk_proc.rs that cannot be the unix ones.
   Everything platform-neutral (Spec, the trust epoch, the live runs, shell_target, the
   consent plumbing) stays in desk_proc.rs and is shared, so v0.9.6's behaviour is ONE code
   path; this file only supplies what the unix side does with fds, signals and /proc:

   - Pinned / Ident: Windows has no O_PATH fd and no fexecve either. pin() holds the program
     (and pin_dir() the cwd) open, records its identity (volume serial + file index, size,
     last-write time: GetFileInformationByHandle, from the OPEN object), and start() rechecks
     that identity under the lifecycle lock and launches the open object's CURRENT path
     (GetFinalPathNameByHandleW): a rename-away during the dialog still runs the approved
     object, a rewrite in place or a different file at the old name is EPERM. A reparse point
     (symlink, junction, app-execution alias) is opened as itself and refused, the twin of
     O_NOFOLLOW. WEAKER than Linux's exec-by-fd: a swap in the instant between the recheck and
     CreateProcess is not caught (same stance as the macOS port, which has no fexecve either).
   - Run kill: each child is assigned to a Job Object, so kill() / kill_all reach the whole
     tree (the process group's job on unix). A Windows kill has no signal: every signal ends
     the job, and the signal asked for is what the page reads back.
   - child_path: the same rules as the unix PATH cleaning (R4/S1-S3/V1/W1), on ';' lists and
     drive paths: only absolute entries, each in its canonical form, none inside the vault or
     the child's cwd (Windows would look a bare name up in the cwd FIRST, and the cwd is
     inside the vault, which plugins write). */
use super::{ChildPath, Launch, Spec};
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

type Handle = *mut core::ffi::c_void;

const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// 08-F6: the child starts with its first thread suspended, joins its job, and only then runs
const CREATE_SUSPENDED: u32 = 0x0000_0004;
/// 03-F2: the program pin lets others READ only (no write, no delete, no rename over it)
const FILE_SHARE_READ: u32 = 0x1;
const FILE_SHARE_WRITE: u32 = 0x2;
const FILE_SHARE_DELETE: u32 = 0x4;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
const TH32CS_SNAPTHREAD: u32 = 0x4;
const THREAD_SUSPEND_RESUME: u32 = 0x2;
/// RC1: the variable cmd.exe and CreateProcess (NeedCurrentDirectoryForExePathW) read to skip
/// the implicit current-directory search for a bare command name
pub const NO_CWD_SEARCH: &str = "NoDefaultCurrentDirectoryInExePath";

#[link(name = "kernel32")]
extern "system" {
    fn CreateJobObjectW(attr: *mut core::ffi::c_void, name: *const u16) -> Handle;
    fn SetInformationJobObject(job: Handle, class: i32, info: *const core::ffi::c_void, len: u32) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
    fn Thread32First(snap: Handle, entry: *mut ThreadEntry32) -> i32;
    fn Thread32Next(snap: Handle, entry: *mut ThreadEntry32) -> i32;
    fn OpenThread(access: u32, inherit: i32, tid: u32) -> Handle;
    fn ResumeThread(h: Handle) -> u32;
    fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    fn TerminateJobObject(job: Handle, code: u32) -> i32;
    fn CloseHandle(h: Handle) -> i32;
    fn GetFileInformationByHandle(h: Handle, info: *mut ByHandleFileInfo) -> i32;
    fn GetFinalPathNameByHandleW(h: Handle, buf: *mut u16, len: u32, flags: u32) -> u32;
}

/// BY_HANDLE_FILE_INFORMATION (FILETIMEs as two u32: the struct is 4-aligned, 52 bytes)
#[repr(C)]
struct ByHandleFileInfo {
    attributes: u32,
    created: [u32; 2],
    accessed: [u32; 2],
    written: [u32; 2],
    volume: u32,
    size_high: u32,
    size_low: u32,
    links: u32,
    index_high: u32,
    index_low: u32,
}

/// JOBOBJECT_BASIC_LIMIT_INFORMATION (repr(C) gives the documented padding on x86/x64/ARM64)
#[repr(C)]
#[derive(Default)]
struct JobBasicLimits {
    per_process_user_time: i64,
    per_job_user_time: i64,
    limit_flags: u32,
    min_working_set: usize,
    max_working_set: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

/// JOBOBJECT_EXTENDED_LIMIT_INFORMATION (IO_COUNTERS = six u64)
#[repr(C)]
#[derive(Default)]
struct JobExtendedLimits {
    basic: JobBasicLimits,
    io: [u64; 6],
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory: usize,
    peak_job_memory: usize,
}

/// THREADENTRY32
#[repr(C)]
struct ThreadEntry32 {
    size: u32,
    usage: u32,
    thread_id: u32,
    owner_pid: u32,
    base_pri: i32,
    delta_pri: i32,
    flags: u32,
}

/* ---- the Job Object that owns one child (and what it starts) */

pub(super) struct JobHandle(Handle);

// SAFETY: the HANDLE is only used by kill() and Drop; Run sits behind an Arc and both take &self.
unsafe impl Send for JobHandle {}
unsafe impl Sync for JobHandle {}

impl JobHandle {
    /// a job holding `child` (null job = no tree kill: kill() falls back to the child alone).
    /// 08-F6: build() starts the child SUSPENDED, so it is in the job before its first
    /// instruction (nothing it starts can be outside it), and the job is KILL_ON_JOB_CLOSE: when
    /// the app dies without running Drop, the kernel closes the last handle and ends the tree
    /// (the PDEATHSIG twin). The caller resumes the child after this (resume()).
    pub(super) fn assign(child: &Child) -> JobHandle {
        // SAFETY: plain Win32 calls; the child's own process handle (std keeps it open) carries
        // PROCESS_SET_QUOTA | PROCESS_TERMINATE from CreateProcess; `lim` outlives the call
        unsafe {
            let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if job.is_null() {
                return JobHandle(job);
            }
            let mut lim = JobExtendedLimits::default();
            lim.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                &lim as *const JobExtendedLimits as *const core::ffi::c_void,
                std::mem::size_of::<JobExtendedLimits>() as u32,
            );
            if set == 0 || AssignProcessToJobObject(job, child.as_raw_handle() as Handle) == 0 {
                CloseHandle(job);
                return JobHandle(std::ptr::null_mut());
            }
            JobHandle(job)
        }
    }

    /// end the whole tree; false when there is no job or the call failed
    pub(super) fn terminate(&self) -> bool {
        // SAFETY: self.0 is a live job handle until Drop
        !self.0.is_null() && unsafe { TerminateJobObject(self.0, 1) != 0 }
    }

    pub(super) fn is_null(&self) -> bool {
        self.0.is_null()
    }

    /// tests: a run whose job could not be made (kill falls back to the pid)
    #[cfg(test)]
    pub(super) fn none() -> JobHandle {
        JobHandle(std::ptr::null_mut())
    }
}

impl Drop for JobHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: closing the handle we created; a forgotten run takes its tree with it
            unsafe {
                TerminateJobObject(self.0, 1);
                CloseHandle(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

/// kill() of a child with no usable job: end just that process (by pid; it is a child of ours that
/// kill() has just seen not reaped)
pub(super) fn terminate_pid(pid: u32) -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn TerminateProcess(h: Handle, code: u32) -> i32;
    }
    const PROCESS_TERMINATE: u32 = 0x0001;
    // SAFETY: plain Win32 calls; the handle is closed before returning
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if h.is_null() {
            return false;
        }
        let ok = TerminateProcess(h, 1) != 0;
        CloseHandle(h);
        ok
    }
}

/// 08-F6: let a child started SUSPENDED (build) run, once it is in its job. std does not hand out
/// the primary thread handle (ChildExt::main_thread_handle is unstable), so the threads of `pid`
/// come from a Toolhelp32 snapshot (a suspended new process has exactly one). Err = none resumed:
/// the caller ends the child instead of leaving it frozen.
pub(super) fn resume(pid: u32) -> std::io::Result<()> {
    let invalid = usize::MAX as Handle; // INVALID_HANDLE_VALUE
    // SAFETY: plain Win32 calls; every handle opened here is closed here; `e` is a valid,
    // sized THREADENTRY32 for the whole walk
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == invalid || snap.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let mut e = ThreadEntry32 { size: std::mem::size_of::<ThreadEntry32>() as u32, usage: 0, thread_id: 0, owner_pid: 0, base_pri: 0, delta_pri: 0, flags: 0 };
        let mut resumed = 0;
        let mut more = Thread32First(snap, &mut e) != 0;
        while more {
            if e.owner_pid == pid {
                let t = OpenThread(THREAD_SUSPEND_RESUME, 0, e.thread_id);
                if !t.is_null() {
                    if ResumeThread(t) != u32::MAX {
                        resumed += 1;
                    }
                    CloseHandle(t);
                }
            }
            e.size = std::mem::size_of::<ThreadEntry32>() as u32;
            more = Thread32Next(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        if resumed == 0 {
            return Err(std::io::Error::other(format!("no thread of process {pid} could be resumed")));
        }
        Ok(())
    }
}

pub fn sig_name(n: i32) -> &'static str {
    if n == 9 {
        "SIGKILL"
    } else {
        "SIGTERM"
    }
}

pub fn sig_num(name: &str) -> Option<i32> {
    Some(match name.trim_start_matches("SIG").to_ascii_uppercase().as_str() {
        "KILL" => 9,
        "" | "TERM" | "INT" | "HUP" | "QUIT" | "ABRT" => 15,
        _ => return None,
    })
}

/* ---- identity of an open file / directory */

/// what one GetFileInformationByHandle of the OPEN object says it is. A directory is compared
/// on (volume, index) only: its size / write time move whenever an entry in it changes (R1)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ident {
    volume: u32,
    index: u64,
    size: u64,
    written: u64,
    is_dir: bool,
}

impl Ident {
    pub(super) fn same_as(&self, was: &Ident) -> bool {
        if self.is_dir != was.is_dir {
            return false;
        }
        if was.is_dir {
            return (self.volume, self.index) == (was.volume, was.index);
        }
        self == was
    }

    /// (volume, index, size, write time) as the unix (dev, ino, size, mtime) of #74's cache key
    fn key(&self) -> (u64, u64, u64, (i64, i64), (i64, i64)) {
        (self.volume as u64, self.index, self.size, (self.written as i64, 0), (0, 0))
    }
}

fn handle_ident(f: &File) -> Option<(Ident, u32)> {
    let mut info = std::mem::MaybeUninit::<ByHandleFileInfo>::zeroed();
    // SAFETY: the handle is open; the call fills the struct, read only on success
    if unsafe { GetFileInformationByHandle(f.as_raw_handle() as Handle, info.as_mut_ptr()) } == 0 {
        return None;
    }
    let info = unsafe { info.assume_init() };
    let ident = Ident {
        volume: info.volume,
        index: (info.index_high as u64) << 32 | info.index_low as u64,
        size: (info.size_high as u64) << 32 | info.size_low as u64,
        written: (info.written[1] as u64) << 32 | info.written[0] as u64,
        is_dir: info.attributes & FILE_ATTRIBUTE_DIRECTORY != 0,
    };
    Some((ident, info.attributes))
}

/// open `p` as ITSELF: a reparse point is not followed (the O_NOFOLLOW twin). `share` = what
/// others may do with it while we hold it (03-F2: the pins deny write / delete)
fn open_nofollow(p: &Path, share: u32) -> std::io::Result<File> {
    OpenOptions::new().read(true).share_mode(share).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS).open(p)
}

/// std's default sharing (what ident_of keeps: it only reads an identity and lets go)
const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
/// 03-F2: a pinned PROGRAM: nobody can write it, delete it, rename it away or rename another
/// file onto its name while it is held (a rename over the name needs DELETE on the target)
const SHARE_PROGRAM: u32 = FILE_SHARE_READ;
/// 03-F2: a pinned CWD: entries inside it may change, the directory cannot be renamed or replaced
const SHARE_DIR: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;

/// RC3: a drive-absolute path (`C:\x`, `\\?\C:\x`) and nothing else: no UNC (`\\h\s`,
/// `\\?\UNC\..`), no device (`\\.\..`), no GLOBALROOT / volume GUID (`\\?\..` not a disk), no
/// drive-relative `C:x`. A pure string test: it touches no file system, so it can run BEFORE any
/// canonicalize / metadata (each of which would make SMB/WebDAV authenticate to the host)
pub fn disk_abs(p: &Path) -> bool {
    use std::path::{Component, Prefix};
    let mut c = p.components();
    matches!(c.next(), Some(Component::Prefix(px)) if matches!(px.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && matches!(c.next(), Some(Component::RootDir))
}

/// RC3: true when `p` names nothing outside a local drive: drive-absolute, or a plain relative
/// path (no prefix, no root: it is joined onto a drive-absolute cwd before use)
pub fn local_or_relative(p: &Path) -> bool {
    use std::path::Component;
    match p.components().next() {
        Some(Component::Prefix(_)) => disk_abs(p),
        Some(Component::RootDir) => false, // `\x`: the CURRENT drive's root, whatever that is
        _ => true,
    }
}

/// RC2: a name CreateProcess runs as a PE image with no help from std: it ends in `.exe`
/// (ASCII case-insensitive). std appends `.exe` to anything else and runs THAT if it exists
/// (resolve_exe), and wraps `.bat`/`.cmd` in cmd.exe; neither is what was pinned and shown
pub fn exe_name(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}

/// RC2: a batch script (`.bat` / `.cmd`): runs only through an explicit cmd.exe
pub fn batch_name(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"))
}

/// RC2: %SystemRoot%\System32\cmd.exe, canonical (the only program verbatim may go to)
pub fn system_cmd() -> Option<PathBuf> {
    let root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("windir")).unwrap_or_else(|| OsString::from(r"C:\Windows"));
    let p = PathBuf::from(root).join("System32").join("cmd.exe");
    if !disk_abs(&p) {
        return None;
    }
    p.canonicalize().ok()
}

/// RC2: is `file` (a canonical path) the system cmd.exe?
pub fn is_system_cmd(file: &Path) -> bool {
    system_cmd().is_some_and(|c| same_name(&c, file))
}

/// the name the kernel gives the open object right now (normalized, DOS volume), `\\?\` dropped
fn final_path(f: &File) -> std::io::Result<PathBuf> {
    let h = f.as_raw_handle() as Handle;
    let mut buf = vec![0u16; 512];
    loop {
        // SAFETY: buf has buf.len() u16 of room; flags 0 = FILE_NAME_NORMALIZED | VOLUME_NAME_DOS
        let n = unsafe { GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, 0) } as usize;
        if n == 0 {
            return Err(std::io::Error::last_os_error());
        }
        if n >= buf.len() {
            buf.resize(n + 1, 0);
            continue;
        }
        buf.truncate(n);
        use std::os::windows::ffi::OsStringExt;
        let raw = PathBuf::from(OsString::from_wide(&buf));
        let p = plain(&raw);
        // 03-F10: drop `\\?\` only where Win32 reads the plain form as the SAME name (what std's
        // from_wide_to_user_path checks): a trailing dot / space or a device name would name
        // another file once it goes through GetFullPathNameW (CreateProcess, current_dir)
        if p != raw && std::path::absolute(&p).ok().as_deref() != Some(p.as_path()) {
            return Err(std::io::Error::other(format!("{} names another file without its \\\\?\\ prefix", raw.display())));
        }
        return Ok(p);
    }
}

/// `\\?\C:\x` -> `C:\x`, `\\?\UNC\h\s` -> `\\h\s` (what canonicalize returns is verbatim; child
/// programs, PATH lists and the comparisons below want the plain form)
pub(super) fn plain(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(r) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{r}"));
    }
    match s.strip_prefix(r"\\?\") {
        Some(r) if r.as_bytes().get(1) == Some(&b':') => PathBuf::from(r),
        _ => p.to_path_buf(),
    }
}

/// Windows file names compare without case
fn same_name(a: &Path, b: &Path) -> bool {
    plain(a).to_string_lossy().to_lowercase() == plain(b).to_string_lossy().to_lowercase()
}

/// Z2: the identity of `p` from the object itself (opened as itself, never through a link),
/// refused when it is a reparse point or is not at exactly `p`
pub(super) fn ident_of(p: &Path) -> Result<Ident, String> {
    let f = open_nofollow(p, SHARE_ALL).map_err(|e| format!("ENOENT: {}: {e}", p.display()))?;
    let (id, attrs) = handle_ident(&f).ok_or_else(|| format!("ENOENT: {}: {}", p.display(), std::io::Error::last_os_error()))?;
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(format!("ELOOP: {} is a symlink (swapped in after it was resolved); not opened", p.display()));
    }
    let at = final_path(&f).map_err(|e| format!("ENOENT: {}: {e}", p.display()))?;
    if !same_name(&at, p) {
        return Err(format!("EAGAIN: {}: the object opened is {} (a directory on the way was swapped); not opened", p.display(), at.display()));
    }
    Ok(id)
}

/// Y1/AA2: the program, or the cwd, held open from the question to the exec
pub struct Pinned {
    file: File,
    path: PathBuf,
    ident: Ident,
}

impl Pinned {
    /// Y1: the open object is still what it was when pinned (compared on the held handle)
    pub(super) fn unchanged(&self) -> bool {
        handle_ident(&self.file).is_some_and(|(now, _)| now.same_as(&self.ident))
    }

    /// #74 (spawn_allow): the key of the program-hash cache
    pub fn stat_key(&self) -> (u64, u64, u64, (i64, i64), (i64, i64)) {
        self.ident.key()
    }

    /// #74: the pinned file read through a duplicate of the held handle — the very object that
    /// was pinned, never the pathname again
    pub fn open_read(&self) -> std::io::Result<File> {
        use std::io::Seek;
        let mut f = self.file.try_clone()?;
        f.rewind()?;
        Ok(f)
    }

    /// where the held object is NOW (it survives a rename-away of the pinned name)
    pub(super) fn launch_path(&self) -> Result<PathBuf, String> {
        final_path(&self.file).map_err(|e| format!("EPERM: pin {}: {e}", self.path.display()))
    }
}

/// Y1: hold `file` (an absolute canonical path) open from now until the exec. Refused: not
/// openable, a reparse point, not a regular file, or the open object is not at exactly `file`
pub fn pin(file: &str) -> Result<Pinned, String> {
    if file.contains('\0') {
        return Err(format!("EINVAL: spawn {file}: NUL in the path"));
    }
    let p = PathBuf::from(file);
    // RC3: never opened when it is not on a local drive (an SMB / WebDAV open authenticates)
    if !disk_abs(&p) {
        return Err(format!("EACCES: spawn {file}: not a path on a local drive (network and device paths are refused)"));
    }
    // RC2: only a real .exe is a program: std would run `<file>.exe` for anything else, and a
    // .bat / .cmd runs only through an explicit cmd.exe (the program the dialog then names)
    if !exe_name(&p) {
        return Err(format!("EINVAL: spawn {file}: not an .exe (a .bat / .cmd runs only as cmd.exe /d /c <script>)"));
    }
    let f = open_nofollow(&p, SHARE_PROGRAM).map_err(|e| format!("ENOENT: spawn {file}: {e}"))?;
    let (ident, attrs) = handle_ident(&f).ok_or_else(|| format!("ENOENT: spawn {file}: {}", std::io::Error::last_os_error()))?;
    if ident.is_dir || attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(format!("EACCES: spawn {file}: not a regular executable file"));
    }
    let at = final_path(&f).map_err(|e| format!("ENOENT: spawn {file}: {e}"))?;
    if !same_name(&at, &p) {
        return Err(format!("EAGAIN: spawn {file}: the file opened is {} (moved while it was opened); nothing asked", at.display()));
    }
    Ok(Pinned { file: f, path: p, ident })
}

/// AA2: hold the canonical cwd `dir` open from now until the exec. Refused: not openable, a
/// reparse point, not a directory, or the open object is not at exactly `dir`
pub fn pin_dir(dir: &Path) -> Result<Pinned, String> {
    if !disk_abs(dir) {
        return Err(format!("EACCES: spawn: cwd {} is not a path on a local drive (network and device paths are refused)", dir.display()));
    }
    let f = open_nofollow(dir, SHARE_DIR).map_err(|e| format!("ENOENT: spawn: cwd {}: {e}", dir.display()))?;
    let (ident, attrs) = handle_ident(&f).ok_or_else(|| format!("ENOENT: spawn: cwd {}: {}", dir.display(), std::io::Error::last_os_error()))?;
    if !ident.is_dir || attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(format!("ENOTDIR: spawn: cwd {} is not a directory", dir.display()));
    }
    let at = final_path(&f).map_err(|e| format!("ENOENT: spawn: cwd {}: {e}", dir.display()))?;
    if !same_name(&at, dir) {
        return Err(format!("EAGAIN: spawn: cwd {}: the directory opened is {} (moved while it was opened); nothing asked", dir.display(), at.display()));
    }
    Ok(Pinned { file: f, path: dir.to_path_buf(), ident })
}

/* ---- the child */

/// Y1/AA2: CreateProcess runs the held program at the path the open handle has now, in the held
/// cwd's current path, with the cleaned PATH. No console window flashes for a console program
/// (the app is a GUI process). argv0 has no meaning here: the program sees its own path.
pub(super) fn build(sp: &Spec, path: &ChildPath, prog: &Pinned, dir: &Pinned) -> Command {
    use std::os::windows::process::CommandExt;
    // 03-F10: a held object whose path cannot be read now is NOT launched by its old name (that
    // name may hold another file): NO_EXEC_PATH is a device, never a program or a directory, so
    // CreateProcess fails. start() has refused that case already (launchable)
    let file = prog.launch_path().unwrap_or_else(|_| PathBuf::from(NO_EXEC_PATH));
    let cwd = dir.launch_path().unwrap_or_else(|_| PathBuf::from(NO_EXEC_PATH));
    let mut c = Command::new(file);
    if sp.verbatim {
        // Node's windowsVerbatimArguments: one line, as written (Spec::verbatim)
        if !sp.args.is_empty() {
            c.raw_arg(sp.args.join(" "));
        }
    } else {
        c.args(&sp.args);
    }
    // 08-F6: SUSPENDED until start() has put it in its job (JobHandle::assign, then resume)
    c.current_dir(cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    for (k, v) in &sp.env {
        c.env(k, v);
    }
    c.env("PATH", path.as_os_str());
    // RC1: cmd.exe and CreateProcess look a bare command name up in the CURRENT directory (the
    // vault, which plugins and synced content write) before PATH; this variable turns that off
    // (NeedCurrentDirectoryForExePathW). Set AFTER the plugin env, and std's Windows env keys
    // are case-insensitive, so no spelling of it in the plugin env survives
    c.env(NO_CWD_SEARCH, "1");
    c
}

/// RC2 + 03-F10, rechecked in start() under the lifecycle lock right before CreateProcess:
/// the held program is still at a name CreateProcess runs as itself (`.exe`, no std rewrite),
/// its path and the cwd's are readable (never the stale name), and a verbatim line goes only to
/// the system cmd.exe (std's batch escaping does not apply to a raw line, 03-F5)
pub(super) fn launchable(sp: &Spec, prog: &Pinned, dir: &Pinned) -> Result<(), String> {
    let file = prog.launch_path()?;
    if !exe_name(&file) || !disk_abs(&file) {
        return Err(format!("EPERM: spawn {}: the program is now {} (not a local .exe); not run", sp.file, file.display()));
    }
    let cwd = dir.launch_path()?;
    if !disk_abs(&cwd) {
        return Err(format!("EPERM: spawn {}: the cwd is now {} (not on a local drive); not run", sp.file, cwd.display()));
    }
    if sp.verbatim && !is_system_cmd(&file) {
        return Err(format!("EINVAL: spawn {}: windowsVerbatimArguments is only for the system cmd.exe; not run", sp.file));
    }
    Ok(())
}

impl Launch<'_> {
    /// the held opener's current path (there is no fd to exec)
    pub fn program(&self) -> String {
        self.prog.launch_path().unwrap_or_else(|_| self.prog.path.clone()).to_string_lossy().into_owned()
    }

    /// the target, the cwd and the cleaned PATH onto the caller's opener Command
    pub fn apply<'c>(&self, c: &'c mut Command) -> &'c mut Command {
        let _ = self.argv0;
        c.arg(self.arg).current_dir(self.cwd).env("PATH", &self.path)
    }
}

/// what the shell opener is on Windows: main.rs hands the allowed target to ShellExecuteW (one
/// LPCWSTR, never cmd.exe) and ignores Launch::program(); this is a real binary for the consent
/// plumbing to resolve, pin and name in the dialog
pub(super) fn opener_program() -> String {
    let root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("windir")).unwrap_or_else(|| OsString::from(r"C:\Windows"));
    PathBuf::from(root).join("explorer.exe").to_string_lossy().into_owned()
}

/* ---- the child's PATH (R4 + S1-S3 + V1 + W1, on Windows) */

/// a PATH that no lookup can ever resolve through: an absolute entry that is a device, never a
/// directory (W1; /dev/null on unix)
pub const NO_EXEC_PATH: &str = r"\\.\NUL";

/// a folded, case-less form for the confinement tests
fn fold(p: &Path) -> String {
    plain(p).to_string_lossy().to_lowercase().replace('/', "\\").trim_end_matches('\\').to_string()
}

/// is `f` the folded root `r`, or inside it?
fn inside(f: &str, r: &str) -> bool {
    f == r || f.strip_prefix(r).is_some_and(|rest| rest.starts_with('\\'))
}

/// S3 + V1: the directory the child may look programs up in for `dir` (an absolute PATH entry):
/// its canonical plain form, or None = drop the entry. A form holding ';' would split PATH.
/// RC3: an entry that is not drive-absolute (UNC, device, `\\?\` non-disk, `C:x`) is dropped
/// BEFORE it is canonicalized: resolving it would authenticate to the host it names
fn path_dir_ok(dir: &Path, confine: &[&Path]) -> Option<PathBuf> {
    if !disk_abs(dir) {
        return None;
    }
    let canon = plain(&dir.canonicalize().ok().filter(|c| c.is_absolute() && c.is_dir() && disk_abs(c))?);
    if canon.as_os_str().to_string_lossy().contains(';') {
        return None;
    }
    let forms = [fold(dir), fold(&canon)];
    let opener = fold(Path::new(super::OPENER_CWD));
    let mut roots: Vec<String> = Vec::new();
    for (i, r) in confine.iter().enumerate().filter(|(_, r)| r.is_absolute()) {
        // 03-F8: only the opener's cwd (the system drive root, which plugins cannot write) is
        // exempt, and never as the FIRST entry (the vault): a vault at a drive root (`E:\`, a
        // USB stick) still confines its whole drive
        if i > 0 && fold(r) == opener {
            continue;
        }
        roots.push(fold(r));
        if disk_abs(r) {
            if let Ok(c) = r.canonicalize() {
                roots.push(fold(&c));
            }
        }
    }
    let bad = forms.iter().any(|f| roots.iter().any(|r| inside(f, r)));
    (!bad).then_some(canon)
}

/// W1: the system directories, each confinement-checked; NO_EXEC_PATH when none passes
fn safe_path(confine: &[&Path]) -> OsString {
    let root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("windir")).unwrap_or_else(|| OsString::from(r"C:\Windows"));
    let root = PathBuf::from(root);
    let mut out: Vec<PathBuf> = Vec::new();
    for d in [root.join("System32"), root] {
        if let Some(c) = path_dir_ok(&d, confine) {
            if !out.contains(&c) {
                out.push(c);
            }
        }
    }
    std::env::join_paths(out).ok().filter(|p| !p.is_empty()).unwrap_or_else(|| OsString::from(NO_EXEC_PATH))
}

/// R4 + S1-S3 + V1: the PATH a child runs with, from the PATH it would have had — only absolute
/// entries, each in its canonical form, none inside a `confine` root (the vault, the child's cwd)
pub fn child_path(path: &OsStr, confine: &[&Path]) -> OsString {
    let kept: Vec<PathBuf> = std::env::split_paths(path).filter(|d| d.is_absolute() && disk_abs(d)).filter_map(|d| path_dir_ok(&d, confine)).collect();
    match std::env::join_paths(kept) {
        Ok(p) if !p.is_empty() => p,
        _ => safe_path(confine),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("deskwin-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }

    /// cmd.exe with `args`, prepared as desk_proc_spawn does after the dialog (pinned program and
    /// cwd, cleaned PATH), run to the end: (stdout, exit code)
    fn run_cmd(args: &[&str], verbatim: bool) -> (String, Option<i32>) {
        run_in(&tmp("verbatim"), args, verbatim)
    }

    /// the same, in the cwd `d`
    fn run_in(d: &Path, args: &[&str], verbatim: bool) -> (String, Option<i32>) {
        let cmd = Path::new(&std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe").canonicalize().unwrap();
        let file = cmd.to_string_lossy().into_owned();
        let d = d.to_path_buf();
        let sp = Spec {
            prog: Some(pin(&file).unwrap()),
            dir: Some(pin_dir(&d).unwrap()),
            file,
            args: args.iter().map(|s| s.to_string()).collect(),
            cwd: d.clone(),
            root: d,
            env: vec![],
            argv0: None,
            verbatim,
            path: None,
        };
        let r = super::super::start(super::super::prepare(sp, std::env::var_os("PATH")), &super::super::lifecycle()).unwrap();
        let mut o = vec![];
        for _ in 0..200 {
            let c = r.read(std::time::Duration::from_millis(50));
            o.extend(super::super::latin1_to_bytes(&c.out));
            if c.done {
                return (String::from_utf8_lossy(&o).trim().to_string(), c.exit);
            }
        }
        panic!("cmd.exe never finished");
    }

    /// What the page sends for exec() and `shell: true` now that it says win32: Node's
    /// `cmd.exe /d /s /c "<line>"` with windowsVerbatimArguments. Verbatim, cmd strips the outer
    /// quotes and runs the line as written; quoted by the argv rules instead, the line reaches
    /// cmd as `\"echo ...\"` and does not run.
    #[test]
    fn verbatim_cmd_runs_the_line_as_node_sends_it() {
        let line = "\"echo \"a b\"& exit 4\"";
        assert_eq!(run_cmd(&["/d", "/s", "/c", line], true), ("\"a b\"".to_string(), Some(4)));
        let (out, exit) = run_cmd(&["/d", "/s", "/c", line], false);
        assert_ne!((out.as_str(), exit), ("\"a b\"", Some(4)), "argv quoting must not be what verbatim does");
    }

    #[test]
    fn plain_drops_the_verbatim_prefix_only_where_it_is_safe() {
        assert_eq!(plain(Path::new(r"\\?\C:\a\b")), PathBuf::from(r"C:\a\b"));
        assert_eq!(plain(Path::new(r"\\?\UNC\h\s\x")), PathBuf::from(r"\\h\s\x"));
        assert_eq!(plain(Path::new(r"\\?\Volume{1}\x")), PathBuf::from(r"\\?\Volume{1}\x"));
        assert_eq!(plain(Path::new(r"C:\a")), PathBuf::from(r"C:\a"));
    }

    #[test]
    fn child_path_keeps_absolute_entries_outside_the_vault_only() {
        let v = tmp("cp");
        let inside_dir = v.join("bin");
        let out_dir = tmp("cp-out");
        std::fs::create_dir_all(&inside_dir).unwrap();
        let path = std::env::join_paths([inside_dir.clone(), PathBuf::from("tools"), PathBuf::from("."), out_dir.clone()]).unwrap();
        let got = child_path(&path, &[v.as_path()]);
        let entries: Vec<PathBuf> = std::env::split_paths(&got).collect();
        assert_eq!(entries, vec![plain(&out_dir)], "{got:?}");
        // nothing absolute left: the system directories, never an empty PATH
        let rel = child_path(OsStr::new("tools;."), &[v.as_path()]);
        assert!(!rel.is_empty());
        assert!(std::env::split_paths(&rel).all(|p| p.is_absolute()), "{rel:?}");
    }

    /// 03-F2: the pinned program cannot be rewritten, deleted, renamed away, or have another file
    /// renamed onto its name while it is held (share READ only); once the pin is gone it can.
    /// A directory is refused as a program, a file as a cwd
    #[test]
    fn f2_a_pinned_program_can_be_neither_written_nor_moved_nor_replaced() {
        let d = tmp("pin");
        let exe = d.join("tool.exe");
        let other = d.join("evil.exe");
        std::fs::write(&exe, b"one").unwrap();
        std::fs::write(&other, b"evil").unwrap();
        let canon = exe.canonicalize().unwrap();
        let p = pin(canon.to_str().unwrap()).expect("pin");
        assert!(p.unchanged());
        assert!(std::fs::write(&exe, b"two-two").is_err(), "rewritten in place while pinned");
        assert!(std::fs::OpenOptions::new().append(true).open(&exe).is_err(), "opened for writing while pinned");
        assert!(std::fs::rename(&exe, d.join("moved.exe")).is_err(), "renamed away while pinned");
        assert!(std::fs::rename(&other, &exe).is_err(), "another file renamed onto the pinned name");
        assert!(std::fs::remove_file(&exe).is_err(), "deleted while pinned");
        assert!(p.unchanged());
        assert!(same_name(&p.launch_path().unwrap(), &exe));
        // the hash still reads the held object, and a second reader (CreateProcess) may open it
        assert!(p.open_read().is_ok());
        assert!(std::fs::File::open(&exe).is_ok(), "a plain reader must still get in");
        drop(p);
        std::fs::write(&exe, b"two-two").expect("free again once the pin is dropped");
        assert!(pin(d.to_str().unwrap()).is_err());
        assert!(pin_dir(&exe).is_err());
        assert!(pin_dir(&d).is_ok());
    }

    /// RC1 (03-F4, 04-F2, 05-F2): a `hijack.cmd` in the child's cwd (the vault) is NOT what a bare
    /// `hijack` in `cmd.exe /d /s /c "..."` runs; the same file named as a path still runs (the
    /// control: the file is there and runnable)
    #[test]
    fn rc1_cmd_never_looks_a_bare_name_up_in_the_vault_cwd() {
        let d = tmp("rc1");
        std::fs::write(d.join("hijack.cmd"), b"@echo HIJACKED\r\n@exit /b 0\r\n").unwrap();
        std::fs::write(d.join("hijack2.bat"), b"@echo HIJACKED\r\n@exit /b 0\r\n").unwrap();
        for line in ["\"hijack\"", "\"hijack2\"", "\"hijack & exit 3\""] {
            let (out, exit) = run_in(&d, &["/d", "/s", "/c", line], true);
            assert!(!out.contains("HIJACKED"), "the vault's script ran for {line}: {out:?} {exit:?}");
        }
        let (out, exit) = run_in(&d, &["/d", "/s", "/c", "\".\\hijack\""], true);
        assert_eq!((out.as_str(), exit), ("HIJACKED", Some(0)), "control: an explicit path runs it");
    }

    /// RC1: whatever spelling of the variable the plugin env carries, the child gets
    /// NoDefaultCurrentDirectoryInExePath=1 (set after the plugin env; Windows env names have no case)
    #[test]
    fn rc1_the_plugin_env_cannot_clear_the_no_cwd_search_variable() {
        let cmd = system_cmd().unwrap();
        let file = cmd.to_string_lossy().into_owned();
        let d = tmp("rc1env");
        let sp = Spec {
            prog: Some(pin(&file).unwrap()),
            dir: Some(pin_dir(&d).unwrap()),
            file,
            args: vec![],
            cwd: d.clone(),
            root: d.clone(),
            env: vec![("nodefaultcurrentdirectoryinexepath".into(), "".into()), ("NoDefaultCurrentDirectoryInExePath".into(), "0".into())],
            argv0: None,
            verbatim: false,
            path: None,
        };
        let c = build(&sp, &ChildPath(OsString::from(NO_EXEC_PATH)), sp.prog.as_ref().unwrap(), sp.dir.as_ref().unwrap());
        let got: Vec<Option<&OsStr>> = c.get_envs().filter(|(k, _)| k.eq_ignore_ascii_case(NO_CWD_SEARCH)).map(|(_, v)| v).collect();
        assert_eq!(got, vec![Some(OsStr::new("1"))], "{got:?}");
    }

    /// RC2 (03-F1, 04-F3): only a real `.exe` is pinned: a `.cmd` / `.bat` / `.com` / extensionless
    /// file is refused before it is even opened, so std never gets to run `<it>.exe` instead
    #[test]
    fn rc2_only_an_exe_is_ever_pinned() {
        let d = tmp("rc2");
        for n in ["build.cmd", "build.bat", "tool.com", "tool", "tool.exe.txt"] {
            let f = d.join(n);
            std::fs::write(&f, b"x").unwrap();
            std::fs::write(d.join(format!("{n}.exe")), b"MZ").unwrap();
            let c = f.canonicalize().unwrap();
            let e = pin(c.to_str().unwrap()).err().unwrap_or_else(|| panic!("{n} was pinned"));
            assert!(e.starts_with("EINVAL:"), "{n}: {e}");
        }
        let ok = d.join("Tool.EXE");
        std::fs::write(&ok, b"MZ").unwrap();
        assert!(pin(ok.canonicalize().unwrap().to_str().unwrap()).is_ok());
        assert!(exe_name(Path::new(r"C:\x\a.ExE")) && !exe_name(Path::new(r"C:\x\a.exe.")) && !exe_name(Path::new(r"C:\x\a")));
        assert!(batch_name(Path::new("a.CMD")) && batch_name(Path::new(r"x\a.bat")) && !batch_name(Path::new("a.exe")));
    }

    /// RC2 (03-F5, 05-F4): a verbatim line goes to the system cmd.exe only; start() refuses it for
    /// any other program (std would hand a .bat's raw line to cmd unescaped)
    #[test]
    fn rc2_verbatim_is_refused_for_anything_but_cmd() {
        let d = tmp("rc2v");
        let exe = d.join("tool.exe");
        std::fs::copy(system_cmd().unwrap(), &exe).unwrap();
        let file = exe.canonicalize().unwrap().to_string_lossy().into_owned();
        let sp = |verbatim| Spec {
            prog: Some(pin(&file).unwrap()),
            dir: Some(pin_dir(&d).unwrap()),
            file: file.clone(),
            args: vec!["/c".into(), "exit 0".into()],
            cwd: d.clone(),
            root: d.clone(),
            env: vec![],
            argv0: None,
            verbatim,
            path: None,
        };
        let s = sp(true);
        let e = launchable(&s, s.prog.as_ref().unwrap(), s.dir.as_ref().unwrap()).unwrap_err();
        assert!(e.starts_with("EINVAL:"), "{e}");
        let s = sp(false);
        assert!(launchable(&s, s.prog.as_ref().unwrap(), s.dir.as_ref().unwrap()).is_ok());
        assert!(is_system_cmd(&system_cmd().unwrap()) && !is_system_cmd(&exe.canonicalize().unwrap()));
        let s = sp(true);
        let r = super::super::start(super::super::prepare(s, std::env::var_os("PATH")), &super::super::lifecycle());
        assert!(r.err().is_some_and(|e| e.starts_with("EINVAL:")), "start() ran verbatim for a copy of cmd");
    }

    /// RC3 (03-F3, 04-F4): only drive-absolute paths; UNC, device, GLOBALROOT, volume GUID and
    /// drive-relative forms are refused by a pure string test, and pin / pin_dir / child_path
    /// never open them
    #[test]
    fn rc3_network_and_device_paths_are_refused_before_any_open() {
        for ok in [r"C:\x", r"\\?\C:\x", r"d:\", "C:/x/y"] {
            assert!(disk_abs(Path::new(ok)), "{ok}");
        }
        for bad in [r"\\attacker.invalid\s\x.exe", "//attacker.invalid/s/x.exe", r"\\?\UNC\attacker.invalid\s\x.exe", r"\\.\pipe\x", r"\\?\GLOBALROOT\Device\Mup\h\s", r"\\?\Volume{0}\x", r"C:x.exe", r"\x.exe", "x.exe", r"\\attacker.invalid@SSL\DavWWWRoot\x"] {
            assert!(!disk_abs(Path::new(bad)), "{bad}");
        }
        assert!(local_or_relative(Path::new(r"bin\x.exe")) && local_or_relative(Path::new(r"C:\x")));
        for bad in [r"\\attacker.invalid\s\x.exe", r"C:x.exe", r"\x.exe", r"\\.\C:\x.exe"] {
            assert!(!local_or_relative(Path::new(bad)), "{bad}");
        }
        assert!(pin(r"\\attacker.invalid\s\x.exe").err().unwrap().starts_with("EACCES:"));
        assert!(pin_dir(Path::new(r"\\attacker.invalid\s")).err().unwrap().starts_with("EACCES:"));
        let v = tmp("rc3");
        let out = tmp("rc3-out");
        let path = std::env::join_paths([PathBuf::from(r"\\attacker.invalid\s"), PathBuf::from(r"\\?\UNC\attacker.invalid\s"), out.clone()]).unwrap();
        let got: Vec<PathBuf> = std::env::split_paths(&child_path(&path, &[v.as_path()])).collect();
        assert_eq!(got, vec![plain(&out)]);
    }

    /// 03-F8: a vault at a drive root confines its whole drive; only the opener's cwd (C:\, and
    /// never as the vault entry) is exempt
    #[test]
    fn f8_a_vault_at_a_drive_root_still_confines_the_path() {
        let sys = system_cmd().unwrap().parent().unwrap().to_path_buf();
        let drive: PathBuf = sys.components().take(2).collect();
        assert!(path_dir_ok(&sys, &[drive.as_path()]).is_none(), "{} kept for a vault at {}", sys.display(), drive.display());
        let v = tmp("f8");
        if fold(&drive) == fold(Path::new(super::super::OPENER_CWD)) {
            assert!(path_dir_ok(&sys, &[v.as_path(), Path::new(super::super::OPENER_CWD)]).is_some());
        }
    }

    /// 03-F10: a directory whose real name Win32 would read as another (`d.`: the trailing dot is
    /// dropped by GetFullPathNameW) is refused, never launched or entered by its plain form
    #[test]
    fn f10_a_name_win32_would_rewrite_is_refused() {
        let d = tmp("f10");
        let odd = PathBuf::from(format!(r"{}\d.", d.display()));
        assert!(odd.to_string_lossy().starts_with(r"\\?\"), "tmp() is canonical (verbatim): {}", odd.display());
        std::fs::create_dir(&odd).unwrap();
        std::fs::create_dir(d.join("d")).unwrap();
        assert!(pin_dir(&odd).is_err(), "pinned {}", odd.display());
        assert!(pin_dir(&d.join("d")).is_ok());
        let _ = std::fs::remove_dir(&odd);
    }

    /// 08-F6 (03-F7): build() starts the child suspended; it is in a KILL_ON_JOB_CLOSE job before it
    /// runs, and only then is it resumed
    #[test]
    fn f6_the_child_joins_a_kill_on_close_job_before_it_runs() {
        use std::os::windows::process::CommandExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn IsProcessInJob(process: Handle, job: Handle, result: *mut i32) -> i32;
            fn QueryInformationJobObject(job: Handle, class: i32, info: *mut core::ffi::c_void, len: u32, ret: *mut u32) -> i32;
        }
        let mut c = Command::new(plain(&system_cmd().unwrap()));
        c.args(["/d", "/c", "exit 7"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        let mut child = c.spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(child.try_wait().unwrap().is_none(), "a suspended child ran to its end");
        let job = JobHandle::assign(&child);
        assert!(!job.is_null());
        let mut inside = 0i32;
        let mut lim = JobExtendedLimits::default();
        let mut ret = 0u32;
        // SAFETY: live handles; out-params sized for the calls
        unsafe {
            assert_ne!(IsProcessInJob(child.as_raw_handle() as Handle, job.0, &mut inside), 0);
            assert_ne!(
                QueryInformationJobObject(job.0, JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS, &mut lim as *mut JobExtendedLimits as *mut core::ffi::c_void, std::mem::size_of::<JobExtendedLimits>() as u32, &mut ret),
                0
            );
        }
        assert_ne!(inside, 0, "not in its job");
        assert_ne!(lim.basic.limit_flags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, 0, "no KILL_ON_JOB_CLOSE");
        resume(child.id()).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(7));
    }

    /* 03-F9: kill() of a child with no job (the fallback, by pid) ends that child, and once the
       waiter has reaped it (and dropped the Child whose handle reserved the pid) kill() is
       false: it never opens the pid again. The check and the terminate share one hold of `st`,
       which the waiter needs to set `reaped`, so no reap can slip in between. */
    #[cfg(windows)]
    #[test]
    fn f9_kill_without_a_job_ends_the_child_and_never_a_reaped_pid() {
        use std::os::windows::process::CommandExt;
        let ping = system_cmd().unwrap().parent().unwrap().join("PING.EXE");
        let mut child = Command::new(plain(&ping))
            .args(["-n", "60", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let run = std::sync::Arc::new(super::super::Run { pid: child.id() as i32, stdin: std::sync::Mutex::new(None), st: std::sync::Mutex::new(super::super::State::default()), cv: std::sync::Condvar::new(), job: JobHandle::none() });
        let r = run.clone();
        let waiter = std::thread::spawn(move || {
            let st = child.wait();
            let mut s = r.st.lock().unwrap_or_else(|e| e.into_inner());
            if s.signal.is_none() {
                s.exit = st.ok().and_then(|x| x.code());
            }
            s.reaped = true;
            drop(s);
            r.cv.notify_all();
            drop(child); // the pid is free for reuse only from here
        });
        assert!(run.kill(9), "the jobless child was not ended");
        waiter.join().unwrap();
        {
            let s = run.st.lock().unwrap();
            assert!(s.reaped);
            assert_eq!(s.signal, Some(9));
        }
        assert!(!run.kill(15), "kill() reached for the pid of a reaped child");
    }
}
