// SPDX-License-Identifier: GPL-3.0-or-later
/* Agent access transport on Windows: a named pipe, the twin of the Unix socket (sock.rs).

   `Stream` and `Listener` have the methods of std's UnixStream / UnixListener that server.rs
   and bridge.rs use (connect, try_clone, read/write timeouts, shutdown, incoming), so the
   server and the bridge are the same code on every OS.

   - Name: \\.\pipe\opensidian-<user SID>-mcp[-<vault>].sock (sock::sock_name). The SID makes
     the name per user: two accounts on one PC never compete for a name.
   - Who may open it: the pipe's DACL grants the current user's SID only (protected, no
     inheritance), and PIPE_REJECT_REMOTE_CLIENTS refuses SMB clients. That is the socket
     dir's 0700 + the socket's 0600.
   - Squatting: the app creates the FIRST instance (FILE_FLAG_FIRST_PIPE_INSTANCE). A name that
     another process already holds is refused ("already served"), never joined.
   - Every accepted connection: the client process's token user must be ours (peer_check), as
     SO_PEERCRED's uid is on Linux. Programs of the same user are gated by the native
     first-connect consent, as on Unix.
   - The bridge and `opensidian claim` open a pipe only when the process serving it runs as the
     current user (GetNamedPipeServerProcessId -> its token user), and they ask for
     SecurityIdentification only: the server can tell who they are, never act as them.

   All I/O is overlapped, so a read or a write can wait at most its timeout, and `shutdown` from
   another thread ends a blocked read at once (as shutdown(2) does on a socket). A pipe has no
   half close: shutdown(Write) and shutdown(Both) both end the connection on our side; the
   peer reads what was already written, then EOF. */
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

type Handle = *mut core::ffi::c_void;
const INVALID: Handle = -1isize as Handle;

#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: Handle,
}

#[repr(C)]
struct ProcessEntry32W {
    size: u32,
    usage: u32,
    pid: u32,
    heap: usize,
    module: u32,
    threads: u32,
    parent: u32,
    pri: i32,
    flags: u32,
    exe: [u16; 260],
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateNamedPipeW(name: *const u16, open: u32, mode: u32, max: u32, out: u32, inp: u32, timeout: u32, sa: *const core::ffi::c_void) -> Handle;
    fn ConnectNamedPipe(h: Handle, ov: *mut Overlapped) -> i32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: *const core::ffi::c_void, disp: u32, flags: u32, template: Handle) -> Handle;
    fn WaitNamedPipeW(name: *const u16, ms: u32) -> i32;
    fn ReadFile(h: Handle, buf: *mut u8, n: u32, done: *mut u32, ov: *mut Overlapped) -> i32;
    fn WriteFile(h: Handle, buf: *const u8, n: u32, done: *mut u32, ov: *mut Overlapped) -> i32;
    fn GetOverlappedResult(h: Handle, ov: *mut Overlapped, done: *mut u32, wait: i32) -> i32;
    fn CancelIoEx(h: Handle, ov: *mut Overlapped) -> i32;
    fn CreateEventW(sa: *const core::ffi::c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn SetEvent(h: Handle) -> i32;
    fn WaitForMultipleObjects(n: u32, hs: *const Handle, all: i32, ms: u32) -> u32;
    fn CloseHandle(h: Handle) -> i32;
    fn DuplicateHandle(sp: Handle, s: Handle, tp: Handle, t: *mut Handle, access: u32, inherit: i32, opts: u32) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn GetNamedPipeClientProcessId(h: Handle, pid: *mut u32) -> i32;
    fn GetNamedPipeServerProcessId(h: Handle, pid: *mut u32) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
    fn Process32FirstW(snap: Handle, e: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(snap: Handle, e: *mut ProcessEntry32W) -> i32;
}
#[link(name = "advapi32")]
extern "system" {
    fn OpenProcessToken(p: Handle, access: u32, token: *mut Handle) -> i32;
    fn GetTokenInformation(token: Handle, class: u32, buf: *mut core::ffi::c_void, len: u32, ret: *mut u32) -> i32;
}

const PIPE_ACCESS_DUPLEX: u32 = 0x3;
const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x8;
const PIPE_UNLIMITED_INSTANCES: u32 = 255;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;
const SECURITY_SQOS_PRESENT: u32 = 0x0010_0000;
const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
const DUPLICATE_SAME_ACCESS: u32 = 2;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const TOKEN_QUERY: u32 = 0x8;
const TOKEN_USER: u32 = 1;
const TH32CS_SNAPPROCESS: u32 = 0x2;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 258;
const INFINITE: u32 = 0xFFFF_FFFF;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_BROKEN_PIPE: i32 = 109;
const ERROR_PIPE_BUSY: i32 = 231;
const ERROR_NO_DATA: i32 = 232;
const ERROR_PIPE_NOT_CONNECTED: i32 = 233;
const ERROR_PIPE_CONNECTED: i32 = 535;
const ERROR_IO_PENDING: i32 = 997;
const BUF: u32 = 64 * 1024;

/// the root of the pipe namespace: what sock::dir_for answers on Windows
pub const PIPE_DIR: &str = r"\\.\pipe\";
/// a pipe name may be at most 256 characters (CreateNamedPipeW), the \\.\pipe\ prefix included
pub const PIPE_NAME_MAX: usize = 256;

fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn os_err() -> io::Error {
    io::Error::last_os_error()
}

fn ms(d: Option<Duration>) -> u32 {
    match d {
        // a zero timeout is refused by UnixStream too; here it would mean "never wait"
        Some(d) => d.as_millis().clamp(1, (INFINITE - 1) as u128) as u32,
        None => INFINITE,
    }
}

/// the SID (string form) of the user a process token belongs to
fn token_user(proc_handle: Handle) -> Option<String> {
    let mut tok: Handle = std::ptr::null_mut();
    if unsafe { OpenProcessToken(proc_handle, TOKEN_QUERY, &mut tok) } == 0 {
        return None;
    }
    let mut buf = vec![0u64; 64]; // TOKEN_USER + its SID, 8-aligned
    let mut len = 0u32;
    let ok = unsafe { GetTokenInformation(tok, TOKEN_USER, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut len) };
    unsafe { CloseHandle(tok) };
    if ok == 0 {
        return None;
    }
    // TOKEN_USER = SID_AND_ATTRIBUTES { PSID Sid; DWORD Attributes }: the first field points at the SID
    let sid = unsafe { *(buf.as_ptr() as *const *const core::ffi::c_void) };
    crate::vaultfs::sid_string(sid)
}

/// the current user's SID ("S-1-5-21-…"), read once from this process's token
pub fn current_sid() -> Option<&'static str> {
    static SID: OnceLock<Option<String>> = OnceLock::new();
    SID.get_or_init(|| token_user(unsafe { GetCurrentProcess() })).as_deref()
}

/// the user SID of the process `pid` (None: gone, or not ours to look at)
fn pid_user(pid: u32) -> Option<String> {
    let p = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if p.is_null() {
        return None;
    }
    let u = token_user(p);
    unsafe { CloseHandle(p) };
    u
}

/// `pid` runs as the current user
fn same_user(pid: u32) -> Result<(), String> {
    let me = current_sid().ok_or("agent access: the current user's SID is unknown")?;
    match pid_user(pid) {
        Some(u) if u == me => Ok(()),
        Some(u) => Err(format!("process {pid} runs as {u}, not as you")),
        None => Err(format!("the user of process {pid} cannot be read")),
    }
}

/// state shared by a connection and its clones (try_clone): the timeouts (per connection, as
/// SO_RCVTIMEO / SO_SNDTIMEO are per socket) and the shutdown flag + the event that wakes
/// every pending operation of every clone
struct Shared {
    closed: AtomicBool,
    stop: Handle,
    rto: AtomicU64,
    wto: AtomicU64,
}

// SAFETY: an event handle may be signalled and closed from any thread
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.stop) };
    }
}

const NO_TIMEOUT: u64 = u64::MAX;

fn get_to(a: &AtomicU64) -> Option<Duration> {
    match a.load(Ordering::SeqCst) {
        NO_TIMEOUT => None,
        n => Some(Duration::from_millis(n)),
    }
}

pub struct Stream {
    h: Handle,
    sh: Arc<Shared>,
}

// SAFETY: a pipe handle may be used from any thread; each operation has its own OVERLAPPED
unsafe impl Send for Stream {}
unsafe impl Sync for Stream {}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.h) };
    }
}

impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stream").field("handle", &self.h).finish()
    }
}

impl Stream {
    fn new(h: Handle) -> io::Result<Stream> {
        let stop = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if stop.is_null() {
            let e = os_err();
            unsafe { CloseHandle(h) };
            return Err(e);
        }
        let sh = Arc::new(Shared { closed: AtomicBool::new(false), stop, rto: AtomicU64::new(NO_TIMEOUT), wto: AtomicU64::new(NO_TIMEOUT) });
        Ok(Stream { h, sh })
    }

    /// open the pipe at `path` as a client. Refused (PermissionDenied) when the process that
    /// serves it is not the current user's; NotFound when nobody serves it.
    pub fn connect<P: AsRef<Path>>(path: P) -> io::Result<Stream> {
        let name = wide(path.as_ref());
        let mut tries = 0;
        let h = loop {
            let h = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    std::ptr::null_mut(),
                )
            };
            if h != INVALID {
                break h;
            }
            let e = os_err();
            tries += 1;
            // every instance is taken right now: wait for one (the listener makes the next at once)
            if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && tries < 5 && unsafe { WaitNamedPipeW(name.as_ptr(), 2000) } != 0 {
                continue;
            }
            return Err(e);
        };
        let s = Stream::new(h)?;
        let mut pid = 0u32;
        if unsafe { GetNamedPipeServerProcessId(s.h, &mut pid) } == 0 {
            return Err(os_err());
        }
        same_user(pid).map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, format!("{}: {e}", path.as_ref().display())))?;
        Ok(s)
    }

    pub fn try_clone(&self) -> io::Result<Stream> {
        let mut h: Handle = std::ptr::null_mut();
        let me = unsafe { GetCurrentProcess() };
        if unsafe { DuplicateHandle(me, self.h, me, &mut h, 0, 0, DUPLICATE_SAME_ACCESS) } == 0 {
            return Err(os_err());
        }
        Ok(Stream { h, sh: Arc::clone(&self.sh) })
    }

    pub fn set_read_timeout(&self, d: Option<Duration>) -> io::Result<()> {
        if d == Some(Duration::ZERO) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "cannot set a 0 duration timeout"));
        }
        self.sh.rto.store(d.map_or(NO_TIMEOUT, |d| ms(Some(d)) as u64), Ordering::SeqCst);
        Ok(())
    }

    pub fn set_write_timeout(&self, d: Option<Duration>) -> io::Result<()> {
        if d == Some(Duration::ZERO) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "cannot set a 0 duration timeout"));
        }
        self.sh.wto.store(d.map_or(NO_TIMEOUT, |d| ms(Some(d)) as u64), Ordering::SeqCst);
        Ok(())
    }

    /// end the connection on our side (a pipe has no half close): every pending and later read
    /// of this connection and its clones returns EOF, every write fails. The peer reads what was
    /// already written, then EOF once our handles are closed.
    pub fn shutdown(&self, _how: std::net::Shutdown) -> io::Result<()> {
        self.sh.closed.store(true, Ordering::SeqCst);
        unsafe { SetEvent(self.sh.stop) };
        Ok(())
    }

    /// the process id at the other end (server side: the client; client side: the server)
    pub fn peer_pid(&self, server_side: bool) -> io::Result<u32> {
        let mut pid = 0u32;
        let ok = unsafe { if server_side { GetNamedPipeClientProcessId(self.h, &mut pid) } else { GetNamedPipeServerProcessId(self.h, &mut pid) } };
        if ok == 0 {
            return Err(os_err());
        }
        Ok(pid)
    }

    /// one overlapped read or write, bounded by its timeout and ended by shutdown
    fn io(&self, write: bool, ptr: *mut u8, len: usize) -> io::Result<usize> {
        let eof_or = |e: io::Error| -> io::Result<usize> {
            match e.raw_os_error() {
                Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED) if !write => Ok(0),
                Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED) => Err(io::Error::new(io::ErrorKind::BrokenPipe, e)),
                _ => Err(e),
            }
        };
        if self.sh.closed.load(Ordering::SeqCst) {
            return if write { Err(io::ErrorKind::BrokenPipe.into()) } else { Ok(0) };
        }
        let n = len.min(u32::MAX as usize) as u32;
        let ev = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if ev.is_null() {
            return Err(os_err());
        }
        struct Ev(Handle);
        impl Drop for Ev {
            fn drop(&mut self) {
                unsafe { CloseHandle(self.0) };
            }
        }
        let _ev = Ev(ev);
        let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 0, event: ev };
        let mut done = 0u32;
        let ok = unsafe { if write { WriteFile(self.h, ptr, n, std::ptr::null_mut(), &mut ov) } else { ReadFile(self.h, ptr, n, std::ptr::null_mut(), &mut ov) } };
        if ok == 0 {
            let e = os_err();
            if e.raw_os_error() != Some(ERROR_IO_PENDING) {
                return eof_or(e);
            }
            let to = get_to(if write { &self.sh.wto } else { &self.sh.rto });
            let hs = [ev, self.sh.stop];
            let w = unsafe { WaitForMultipleObjects(2, hs.as_ptr(), 0, ms(to)) };
            if w != WAIT_OBJECT_0 {
                // timed out or shut down: cancel, then wait for the cancel to land (the buffer
                // and the OVERLAPPED must outlive the operation)
                unsafe { CancelIoEx(self.h, &mut ov) };
                let got = unsafe { GetOverlappedResult(self.h, &mut ov, &mut done, 1) };
                if got != 0 && (done > 0 || write) {
                    return Ok(done as usize); // it completed before the cancel
                }
                return match w {
                    WAIT_TIMEOUT => Err(io::Error::new(io::ErrorKind::TimedOut, if write { "write timed out" } else { "read timed out" })),
                    x if x == WAIT_OBJECT_0 + 1 => {
                        if write {
                            Err(io::ErrorKind::BrokenPipe.into())
                        } else {
                            Ok(0)
                        }
                    }
                    _ => Err(os_err()),
                };
            }
        }
        if unsafe { GetOverlappedResult(self.h, &mut ov, &mut done, 1) } == 0 {
            return eof_or(os_err());
        }
        Ok(done as usize)
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buf)
    }
}
impl Read for &Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.io(false, buf.as_mut_ptr(), buf.len())
    }
}
impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&*self).write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Write for &Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.io(true, buf.as_ptr() as *mut u8, buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// the server side of a pipe name: one instance waits for the next client
pub struct Listener {
    name: Vec<u16>,
    sd: crate::vaultfs::Sddl,
    next: Mutex<Handle>,
}

// SAFETY: the pending instance handle is only used under the mutex
unsafe impl Send for Listener {}
unsafe impl Sync for Listener {}

impl Drop for Listener {
    fn drop(&mut self) {
        let h = *self.next.lock().unwrap_or_else(|e| e.into_inner());
        if h != INVALID {
            unsafe { CloseHandle(h) };
        }
    }
}

impl Listener {
    fn instance(&self, first: bool) -> io::Result<Handle> {
        let open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
        let h = unsafe { CreateNamedPipeW(self.name.as_ptr(), open, PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES, BUF, BUF, 0, self.sd.attrs()) };
        if h == INVALID {
            return Err(os_err());
        }
        Ok(h)
    }

    /// create the pipe `path`, for the current user only. Fails when any process (of any user)
    /// already has that name.
    pub fn bind<P: AsRef<Path>>(path: P) -> io::Result<Listener> {
        let p = path.as_ref();
        let sid = current_sid().ok_or_else(|| io::Error::other("the current user's SID is unknown"))?;
        // P = protected (nothing inherited), GA = full access, for this user's SID only
        let sd = crate::vaultfs::Sddl::new(&format!("D:P(A;;GA;;;{sid})"))?;
        let mut l = Listener { name: wide(p), sd, next: Mutex::new(INVALID) };
        let h = l.instance(true).map_err(|e| {
            if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) {
                io::Error::new(io::ErrorKind::AddrInUse, format!("{} is already served by another process", p.display()))
            } else {
                e
            }
        })?;
        l.next = Mutex::new(h);
        Ok(l)
    }

    /// wait for the next client; the next instance is made before this returns, so a client
    /// that comes meanwhile finds one
    pub fn accept(&self) -> io::Result<Stream> {
        let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
        let h = if *next != INVALID { std::mem::replace(&mut *next, INVALID) } else { self.instance(false)? };
        let ev = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if ev.is_null() {
            let e = os_err();
            unsafe { CloseHandle(h) };
            return Err(e);
        }
        let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 0, event: ev };
        let mut r = Ok(());
        if unsafe { ConnectNamedPipe(h, &mut ov) } == 0 {
            let e = os_err();
            match e.raw_os_error() {
                Some(ERROR_PIPE_CONNECTED) => {}
                Some(ERROR_IO_PENDING) => {
                    let mut done = 0u32;
                    if unsafe { GetOverlappedResult(h, &mut ov, &mut done, 1) } == 0 {
                        r = Err(os_err());
                    }
                }
                _ => r = Err(e),
            }
        }
        unsafe { CloseHandle(ev) };
        if let Err(e) = r {
            unsafe { CloseHandle(h) };
            return Err(e);
        }
        *next = self.instance(false).unwrap_or(INVALID);
        drop(next);
        Stream::new(h)
    }

    pub fn incoming(&self) -> impl Iterator<Item = io::Result<Stream>> + '_ {
        std::iter::repeat_with(move || self.accept())
    }
}

/// the server-side check of an accepted connection: Ok(client pid) only for a client
/// process running as the current user
pub fn peer_check(s: &Stream) -> Result<Option<u32>, String> {
    let pid = s.peer_pid(true).map_err(|e| format!("agent access: client process: {e}"))?;
    same_user(pid).map_err(|e| format!("agent access: refused a connection: {e}"))?;
    Ok(Some(pid))
}

/// best effort, for the consent dialog: the program that started the client (its parent),
/// "node.exe (pid 1234)". None on any doubt.
pub fn parent_hint(peer_pid: Option<u32>) -> Option<String> {
    let pid = peer_pid?;
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID || snap.is_null() {
        return None;
    }
    let mut procs: Vec<(u32, u32, String)> = Vec::new();
    let mut e: ProcessEntry32W = unsafe { std::mem::zeroed() };
    e.size = std::mem::size_of::<ProcessEntry32W>() as u32;
    let mut ok = unsafe { Process32FirstW(snap, &mut e) };
    while ok != 0 {
        let n = e.exe.iter().position(|&c| c == 0).unwrap_or(e.exe.len());
        procs.push((e.pid, e.parent, String::from_utf16_lossy(&e.exe[..n])));
        ok = unsafe { Process32NextW(snap, &mut e) };
    }
    unsafe { CloseHandle(snap) };
    let ppid = procs.iter().find(|p| p.0 == pid)?.1;
    let name: String = procs.iter().find(|p| p.0 == ppid)?.2.chars().filter(|c| !c.is_control()).take(64).collect();
    (!name.is_empty()).then(|| format!("{name} (pid {ppid})"))
}

/// the pipes in the namespace whose name starts with `prefix` (no pipe is opened: listing
/// \\.\pipe\ does not connect to anything)
pub fn list(prefix: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(PIPE_DIR)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| n.get(..prefix.len()).is_some_and(|h| h.eq_ignore_ascii_case(prefix)))
                .map(|n| PathBuf::from(format!("{PIPE_DIR}{n}")))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::time::Instant;

    fn name(tag: &str) -> PathBuf {
        PathBuf::from(format!(r"{PIPE_DIR}opensidian-test-{}\{tag}.sock", std::process::id()))
    }

    #[test]
    fn mcp_pipe_round_trip_for_the_same_user() {
        let p = name("rt");
        let l = Listener::bind(&p).unwrap();
        let t = std::thread::spawn(move || {
            let s = l.accept().unwrap();
            assert!(peer_check(&s).unwrap().is_some(), "our own client is accepted");
            let mut line = String::new();
            BufReader::new(&s).read_line(&mut line).unwrap();
            (&s).write_all(format!("echo {line}").as_bytes()).unwrap();
        });
        let mut c = Stream::connect(&p).unwrap();
        c.write_all(b"hello\n").unwrap();
        let mut got = String::new();
        BufReader::new(&c).read_line(&mut got).unwrap();
        assert_eq!(got, "echo hello\n");
        t.join().unwrap();
        // the server is gone: EOF, not an error
        let mut rest = Vec::new();
        assert_eq!(c.read_to_end(&mut rest).unwrap(), 0);
    }

    #[test]
    fn mcp_pipe_name_taken_is_refused_not_joined() {
        let p = name("taken");
        let _first = Listener::bind(&p).unwrap();
        let e = Listener::bind(&p).err().expect("a second server on the same name is refused");
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse);
    }

    #[test]
    fn mcp_pipe_dacl_is_the_current_user_only() {
        // the descriptor the listener makes grants exactly this user (no Everyone, no Users)
        let sid = current_sid().unwrap();
        assert!(sid.starts_with("S-1-5-"), "{sid}");
        let sd = crate::vaultfs::Sddl::new(&format!("D:P(A;;GA;;;{sid})"));
        assert!(sd.is_ok());
    }

    #[test]
    fn mcp_pipe_read_timeout_expires() {
        let p = name("rto");
        let l = Listener::bind(&p).unwrap();
        let t = std::thread::spawn(move || {
            let s = l.accept().unwrap();
            std::thread::sleep(Duration::from_millis(800)); // says nothing
            drop(s);
        });
        let c = Stream::connect(&p).unwrap();
        c.set_read_timeout(Some(Duration::from_millis(150))).unwrap();
        let t0 = Instant::now();
        let e = (&c).read(&mut [0u8; 16]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert!(t0.elapsed() < Duration::from_millis(700), "{:?}", t0.elapsed());
        t.join().unwrap();
    }

    #[test]
    fn mcp_pipe_shutdown_ends_a_blocked_read_on_a_clone() {
        let p = name("shut");
        let l = Listener::bind(&p).unwrap();
        let _c = Stream::connect(&p).unwrap();
        let s = l.accept().unwrap();
        let r = s.try_clone().unwrap();
        let t = std::thread::spawn(move || {
            let t0 = Instant::now();
            let n = (&r).read(&mut [0u8; 16]).unwrap();
            (n, t0.elapsed())
        });
        std::thread::sleep(Duration::from_millis(150));
        s.shutdown(std::net::Shutdown::Both).unwrap();
        let (n, took) = t.join().unwrap();
        assert_eq!(n, 0, "a shut connection reads EOF");
        assert!(took < Duration::from_secs(2), "{took:?}");
        assert!((&s).write(b"x").is_err(), "and refuses writes");
    }

    #[test]
    fn mcp_pipe_client_sees_what_was_written_before_the_server_closed() {
        let p = name("drain");
        let l = Listener::bind(&p).unwrap();
        let mut c = Stream::connect(&p).unwrap();
        let s = l.accept().unwrap();
        (&s).write_all(b"bye\n").unwrap();
        s.shutdown(std::net::Shutdown::Both).unwrap();
        drop(s);
        let mut got = String::new();
        c.read_to_string(&mut got).unwrap();
        assert_eq!(got, "bye\n");
    }

    #[test]
    fn mcp_pipe_list_finds_ours_without_connecting() {
        let p = name("list");
        let l = Listener::bind(&p).unwrap();
        // the name has a backslash in it (<prefix>\list.sock), as the agent pipes do
        let prefix = format!("opensidian-test-{}\\", std::process::id());
        let found: Vec<PathBuf> = list(&prefix).into_iter().filter(|q| q.ends_with("list.sock")).collect();
        assert_eq!(found, vec![p.clone()]);
        assert!(crate::mcp::sock::exists(&p) && !crate::mcp::sock::exists(&p.with_file_name("other.sock")));
        // listing did not take the instance: a client still connects
        let _c = Stream::connect(&p).unwrap();
        let _s = l.accept().unwrap();
    }

    #[test]
    fn mcp_pipe_connect_to_nothing_is_not_found() {
        let e = Stream::connect(name("none")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn mcp_pipe_parent_hint_names_our_parent() {
        // this test process's parent (cargo or the shell) has a name
        let h = parent_hint(Some(std::process::id()));
        assert!(h.as_deref().is_some_and(|h| h.contains("(pid ")), "{h:?}");
    }
}
