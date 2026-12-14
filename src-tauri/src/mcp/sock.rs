// SPDX-License-Identifier: GPL-3.0-or-later
/* Agent access transport (design/mcp-design.md §9 "Socket location", §13.1): a Unix
   domain socket, never a TCP port.

   - Directory: private to the user, 0700, owned by the user.
       Linux:   $XDG_RUNTIME_DIR/opensidian/       (tmpfs, per user)
       Flatpak: $XDG_RUNTIME_DIR/app/<app id>/     (the app's own runtime dir; the bridge
                runs in the same sandbox through `flatpak run --command=opensidian`)
       macOS:   $TMPDIR/opensidian/                (per-user /var/folders/...)
       no runtime dir: a new random <tmp>/opensidian-<uid>-XXXXXX/ (mkdtemp, checked ours
                and 0700); the bridge and `opensidian claim` look in each such dir of ours
     An existing directory must be a real directory (not a symlink) owned by us; its mode
     is narrowed to 0700. Anything else is refused, never used.
   - Socket: mcp.sock (or mcp-<vault>.sock for one vault), mode 0600. A path longer than
     sun_path is refused with a clear error, never truncated.
   - Every accepted connection: the peer's uid (SO_PEERCRED / getpeereid) must be ours,
     or it is dropped. That stops other users; programs of the same user are gated by
     the native first-connect consent (§13.1).
   - The bridge connects only to a socket owned by the current user. */
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const SOCK_NAME: &str = "mcp.sock";

/// the bytes of sun_path, NUL included (Linux 108, macOS / BSD 104)
#[cfg(target_os = "linux")]
pub const SUN_PATH_MAX: usize = 108;
#[cfg(not(target_os = "linux"))]
pub const SUN_PATH_MAX: usize = 104;

/// What the socket directory is derived from (injected so tests need no real env).
#[derive(Debug, Clone, Default)]
pub struct Env {
    pub flatpak_id: Option<OsString>,
    pub xdg_runtime: Option<OsString>,
    pub tmpdir: Option<OsString>,
    pub uid: u32,
    pub macos: bool,
}

#[cfg(unix)]
pub fn uid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail
    unsafe { libc::geteuid() }
}

impl Env {
    #[cfg(unix)]
    pub fn current() -> Env {
        let in_flatpak = Path::new("/.flatpak-info").exists();
        Env {
            flatpak_id: if in_flatpak { std::env::var_os("FLATPAK_ID") } else { None },
            xdg_runtime: std::env::var_os("XDG_RUNTIME_DIR"),
            tmpdir: std::env::var_os("TMPDIR"),
            uid: uid(),
            macos: cfg!(target_os = "macos"),
        }
    }
}

/// the per-user socket directory for `env` (not created here)
pub fn dir_for(env: &Env) -> PathBuf {
    let abs = |o: &Option<OsString>| o.as_ref().map(PathBuf::from).filter(|p| p.is_absolute());
    if env.macos {
        if let Some(t) = abs(&env.tmpdir) {
            return t.join("opensidian");
        }
    }
    match (env.flatpak_id.as_ref().filter(|s| !s.is_empty()), abs(&env.xdg_runtime)) {
        // our own app id, not whatever the variable says: the path is fixed for the bridge
        (Some(_), Some(rt)) => rt.join("app").join(crate::appid::APP_ID),
        (None, Some(rt)) => rt.join("opensidian"),
        _ => fallback_name(env),
    }
}

/// true when `dir_for` lies in a directory only this user can create names in (the
/// per-user runtime dir, the Flatpak app dir, macOS's per-user TMPDIR). Otherwise it is
/// a shared tmp dir, where a fixed name could be made first by someone else: the socket
/// dir there is a fresh random one (`serve_dir`).
pub fn private_base(env: &Env) -> bool {
    dir_for(env) != fallback_name(env)
}

/// the fixed name in the shared tmp dir; random dirs are `<this>-XXXXXX`
fn fallback_name(env: &Env) -> PathBuf {
    let abs = |o: &Option<OsString>| o.as_ref().map(PathBuf::from).filter(|p| p.is_absolute());
    abs(&env.tmpdir).unwrap_or_else(|| PathBuf::from("/tmp")).join(format!("opensidian-{}", env.uid))
}

/// socket file name: the default one, or one per vault (12 hex chars of its id)
pub fn sock_name(vault_id: Option<&str>) -> String {
    match vault_id {
        Some(id) => format!("mcp-{}.sock", &id[..id.len().min(12)]),
        None => SOCK_NAME.to_string(),
    }
}

/// refuse a path that does not fit sun_path (with its NUL): never truncate
pub fn check_len(p: &Path) -> Result<(), String> {
    let n = p.as_os_str().len();
    if n + 1 > SUN_PATH_MAX {
        return Err(format!(
            "agent access: the socket path {} is {n} bytes, over the {} bytes a Unix socket address can hold; refusing to start (set a shorter TMPDIR / XDG_RUNTIME_DIR)",
            p.display(),
            SUN_PATH_MAX - 1
        ));
    }
    Ok(())
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::fs;
    use std::io;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};

    /// create `dir` 0700, or accept an existing one only if it is a real directory owned
    /// by `uid` (narrowed to 0700). A symlink, a file or another user's dir is refused.
    pub fn ensure_private_dir(dir: &Path, uid: u32) -> Result<(), String> {
        match fs::symlink_metadata(dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let mut b = fs::DirBuilder::new();
                std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
                b.recursive(true).create(dir).map_err(|e| format!("agent access: create {}: {e}", dir.display()))?;
            }
            Err(e) => return Err(format!("agent access: {}: {e}", dir.display())),
            Ok(m) => {
                if !m.file_type().is_dir() {
                    return Err(format!("agent access: {} is not a directory (a symlink or file); refused", dir.display()));
                }
                if m.uid() != uid {
                    return Err(format!("agent access: {} is owned by uid {}, not by you; refused", dir.display(), m.uid()));
                }
            }
        }
        let m = fs::symlink_metadata(dir).map_err(|e| e.to_string())?;
        if !m.file_type().is_dir() || m.uid() != uid {
            return Err(format!("agent access: {} changed under us; refused", dir.display()));
        }
        if m.mode() & 0o777 != 0o700 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| format!("agent access: chmod {}: {e}", dir.display()))?;
        }
        Ok(())
    }

    /// a directory we may use as it is: a real directory (not a symlink), owned by `uid`,
    /// mode exactly 0700. Nothing is created or changed.
    pub fn check_private(dir: &Path, uid: u32) -> Result<(), String> {
        let m = fs::symlink_metadata(dir).map_err(|e| format!("agent access: {}: {e}", dir.display()))?;
        if !m.file_type().is_dir() || m.uid() != uid || m.mode() & 0o777 != 0o700 {
            return Err(format!("agent access: {} is not a private directory of yours; refused", dir.display()));
        }
        Ok(())
    }

    /// the random socket dirs of ours in the shared tmp dir (`<tmp>/opensidian-<uid>-XXXXXX`,
    /// each a real 0700 directory owned by us; anything else with that name is skipped)
    fn random_dirs(env: &Env) -> Vec<PathBuf> {
        let base = fallback_name(env);
        let (Some(parent), Some(stem)) = (base.parent(), base.file_name().and_then(|s| s.to_str())) else { return Vec::new() };
        let prefix = format!("{stem}-");
        let mut v: Vec<PathBuf> = fs::read_dir(parent)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.file_name().to_str().is_some_and(|n| n.strip_prefix(&prefix).is_some_and(|r| r.len() == 6 && r.chars().all(|c| c.is_ascii_alphanumeric()))))
                    .map(|e| e.path())
                    .filter(|p| check_private(p, env.uid).is_ok())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    /// where the bridge and the claim command look for sockets: the fixed per-user dir, or
    /// every random dir of ours in the shared tmp dir
    pub fn dirs_to_try(env: &Env) -> Vec<PathBuf> {
        if private_base(env) {
            vec![dir_for(env)]
        } else {
            random_dirs(env)
        }
    }

    /// the socket dir the app serves in, made private here. In a per-user dir: `dir_for`.
    /// In a shared tmp dir: a new random `<tmp>/opensidian-<uid>-XXXXXX` (mkdtemp, 0700),
    /// checked to be ours and 0700; old random dirs of ours without a live socket are
    /// removed first. A name someone else made first is never used.
    pub fn serve_dir(env: &Env) -> Result<PathBuf, String> {
        use std::os::unix::ffi::OsStrExt;
        if private_base(env) {
            let d = dir_for(env);
            ensure_private_dir(&d, env.uid)?;
            return Ok(d);
        }
        for old in random_dirs(env) {
            let socks: Vec<PathBuf> = fs::read_dir(&old).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
            if socks.iter().any(|p| UnixStream::connect(p).is_ok()) {
                continue; // another opensidian serves there
            }
            for p in &socks {
                use std::os::unix::fs::FileTypeExt;
                let claim_file = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.contains(".claim-"));
                if fs::symlink_metadata(p).is_ok_and(|m| m.uid() == env.uid && (m.file_type().is_socket() || claim_file && m.file_type().is_file())) {
                    let _ = fs::remove_file(p);
                }
            }
            let _ = fs::remove_dir(&old); // only when empty
        }
        let template = format!("{}-XXXXXX", fallback_name(env).display());
        let mut buf = std::ffi::CString::new(template.as_bytes()).map_err(|_| "agent access: tmp dir name has a NUL".to_string())?.into_bytes_with_nul();
        // SAFETY: buf is a writable NUL-terminated template ending in XXXXXX, as mkdtemp needs
        let r = unsafe { libc::mkdtemp(buf.as_mut_ptr() as *mut libc::c_char) };
        if r.is_null() {
            return Err(format!("agent access: make a private dir from {template}: {}", io::Error::last_os_error()));
        }
        buf.pop();
        let d = PathBuf::from(std::ffi::OsStr::from_bytes(&buf));
        check_private(&d, env.uid)?;
        check_len(&d.join("mcp-000000000000.sock"))?;
        Ok(d)
    }

    /// bind the socket at `path` (its directory already private), mode 0600. A stale
    /// socket of ours (nobody answers) is replaced; a live one is refused (another
    /// opensidian process serves it); anything that is not our socket is refused.
    pub fn bind(path: &Path, uid: u32) -> Result<UnixListener, String> {
        check_len(path)?;
        if let Ok(m) = fs::symlink_metadata(path) {
            use std::os::unix::fs::FileTypeExt;
            if !m.file_type().is_socket() || m.uid() != uid {
                return Err(format!("agent access: {} exists and is not our socket; refused", path.display()));
            }
            if UnixStream::connect(path).is_ok() {
                return Err(format!("agent access: {} is already served by another opensidian process", path.display()));
            }
            fs::remove_file(path).map_err(|e| format!("agent access: remove stale {}: {e}", path.display()))?;
        }
        let l = UnixListener::bind(path).map_err(|e| format!("agent access: bind {}: {e}", path.display()))?;
        if let Err(e) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(path);
            return Err(format!("agent access: chmod {}: {e}", path.display()));
        }
        Ok(l)
    }

    /// the uid (and, on Linux, the pid) of the process at the other end
    #[cfg(target_os = "linux")]
    pub fn peer(s: &UnixStream) -> io::Result<(u32, Option<u32>)> {
        let mut c = libc::ucred { pid: 0, uid: 0, gid: 0 };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: c and len are valid for the duration of the call, len = size of c
        let r = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, &mut c as *mut _ as *mut libc::c_void, &mut len) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((c.uid, (c.pid > 0).then_some(c.pid as u32)))
    }

    #[cfg(not(target_os = "linux"))]
    pub fn peer(s: &UnixStream) -> io::Result<(u32, Option<u32>)> {
        let (mut uid, mut gid): (libc::uid_t, libc::gid_t) = (0, 0);
        // SAFETY: uid and gid are valid out pointers
        let r = unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((uid, None))
    }

    /// the accept-time check: Ok(peer pid) only for a peer running as `uid`
    pub fn peer_check(s: &UnixStream, uid: u32) -> Result<Option<u32>, String> {
        match peer(s) {
            Ok((u, pid)) if u == uid => Ok(pid),
            Ok((u, _)) => Err(format!("agent access: refused a connection from uid {u} (not {uid})")),
            Err(e) => Err(format!("agent access: peer credentials: {e}")),
        }
    }

    /// the bridge side: the socket must exist, be a socket, and be owned by `uid`
    pub fn check_owner(path: &Path, uid: u32) -> Result<(), String> {
        use std::os::unix::fs::FileTypeExt;
        let m = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if !m.file_type().is_socket() {
            return Err(format!("{} is not a socket", path.display()));
        }
        if m.uid() != uid {
            return Err(format!("{} is owned by uid {}, not by you", path.display(), m.uid()));
        }
        Ok(())
    }

    /// `body` as the file `path` (its directory private), mode 0600: written to a new
    /// temp file next to it, then renamed over it (a link there is replaced, never followed)
    pub fn write_private(path: &Path, body: &str) -> Result<(), String> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else { return Err(format!("{}: no file name", path.display())) };
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = dir.join(format!(".{}.{}-{n}", name.to_string_lossy(), std::process::id()));
        let _ = fs::remove_file(&tmp);
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        let done = f.write_all(body.as_bytes()).and_then(|_| f.sync_all()).and_then(|_| fs::rename(&tmp, path));
        if let Err(e) = done {
            let _ = fs::remove_file(&tmp);
            return Err(format!("{}: {e}", path.display()));
        }
        Ok(())
    }

    /// a small regular file of ours, read without following a link (None on any doubt)
    pub fn read_private(path: &Path, uid: u32, max: u64) -> Option<String> {
        use std::io::Read;
        use std::os::unix::fs::OpenOptionsExt;
        let f = fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).ok()?;
        let m = f.metadata().ok()?;
        if !m.file_type().is_file() || m.uid() != uid || m.len() > max {
            return None;
        }
        let mut s = String::new();
        f.take(max).read_to_string(&mut s).ok()?;
        Some(s)
    }

    /// the parent of `pid`. Linux only (/proc); None elsewhere or on any doubt.
    pub fn ppid(pid: u32) -> Option<u32> {
        #[cfg(target_os = "linux")]
        {
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // pid (comm) state ppid ... — comm may hold spaces and parens: split after the LAST ')'
            stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = pid;
            None
        }
    }

    /// `pid` and the processes that started it, nearest first (at most 64; pid 1 and 0
    /// are never listed). Only `pid` where the parents cannot be known.
    pub fn lineage(pid: u32) -> Vec<u32> {
        let mut v = vec![pid];
        let mut p = pid;
        while v.len() < 64 {
            match ppid(p) {
                Some(q) if q > 1 && !v.contains(&q) => {
                    v.push(q);
                    p = q;
                }
                _ => break,
            }
        }
        v
    }

    /// the claim token file of the socket `sock_name` for the agent program `agent`
    /// (the program that started the bridge): `<socket stem>.claim-<pid>`, or
    /// `<socket stem>.claim-any` where the agent's process cannot be known
    pub fn claim_token_name(sock_name: &str, agent: Option<u32>) -> String {
        let stem = sock_name.strip_suffix(".sock").unwrap_or(sock_name);
        match agent {
            Some(p) => format!("{stem}.claim-{p}"),
            None => format!("{stem}.claim-any"),
        }
    }

    /// best effort hint for the consent dialog: the name of the program that started the
    /// bridge (the peer's parent). Linux only (/proc); None elsewhere or on any doubt.
    pub fn parent_hint(peer_pid: Option<u32>) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            let pid = peer_pid?;
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // pid (comm) state ppid ... — comm may hold spaces and parens: split after the LAST ')'
            let ppid: u32 = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()?;
            let comm = fs::read_to_string(format!("/proc/{ppid}/comm")).ok()?;
            let comm: String = comm.trim().chars().filter(|c| !c.is_control()).take(64).collect();
            (!comm.is_empty()).then(|| format!("{comm} (pid {ppid})"))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = peer_pid;
            None
        }
    }
}

#[cfg(unix)]
pub use imp::*;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::net::UnixStream;

    fn tmp(tag: &str) -> PathBuf {
        // short: sun_path is small and the test tmp dir may be long
        let d = PathBuf::from("/tmp").join(format!("osk-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn mcp_socket_dir_per_platform() {
        let e = |f: Option<&str>, x: Option<&str>, t: Option<&str>, mac: bool| Env {
            flatpak_id: f.map(Into::into),
            xdg_runtime: x.map(Into::into),
            tmpdir: t.map(Into::into),
            uid: 1000,
            macos: mac,
        };
        assert_eq!(dir_for(&e(None, Some("/run/user/1000"), None, false)), PathBuf::from("/run/user/1000/opensidian"));
        assert_eq!(
            dir_for(&e(Some("evil/../x"), Some("/run/user/1000"), None, false)),
            PathBuf::from("/run/user/1000/app").join(crate::appid::APP_ID)
        );
        assert_eq!(dir_for(&e(None, None, Some("/var/folders/ab/T/"), true)), PathBuf::from("/var/folders/ab/T/opensidian"));
        assert_eq!(dir_for(&e(None, None, None, false)), PathBuf::from("/tmp/opensidian-1000"));
        assert_eq!(dir_for(&e(None, Some("relative"), Some("rel2"), false)), PathBuf::from("/tmp/opensidian-1000"));
    }

    #[test]
    fn mcp_socket_overlong_sun_path_refused() {
        let long = PathBuf::from("/").join("x".repeat(SUN_PATH_MAX)).join(SOCK_NAME);
        let e = check_len(&long).unwrap_err();
        assert!(e.contains("over the"), "{e}");
        assert!(check_len(Path::new("/run/user/1000/opensidian/mcp.sock")).is_ok());
        assert!(bind(&long, uid()).is_err(), "bind refuses before touching the fs");
    }

    #[test]
    fn mcp_socket_dir_0700_and_socket_0600() {
        let d = tmp("perm");
        let dir = d.join("opensidian");
        ensure_private_dir(&dir, uid()).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        // an existing dir of ours with a wide mode is narrowed
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        ensure_private_dir(&dir, uid()).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        let p = dir.join(SOCK_NAME);
        let l = bind(&p, uid()).unwrap();
        assert_eq!(fs::symlink_metadata(&p).unwrap().mode() & 0o777, 0o600);
        // a live socket is not stolen by a second bind
        assert!(bind(&p, uid()).unwrap_err().contains("already served"));
        drop(l);
        // a stale one (nobody listening) is replaced
        let _l = bind(&p, uid()).unwrap();
        assert_eq!(fs::symlink_metadata(&p).unwrap().mode() & 0o777, 0o600);
        assert!(check_owner(&p, uid()).is_ok());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mcp_socket_dir_symlink_file_or_foreign_refused() {
        let d = tmp("dirck");
        let real = d.join("real");
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, d.join("link")).unwrap();
        assert!(ensure_private_dir(&d.join("link"), uid()).unwrap_err().contains("not a directory"));
        fs::write(d.join("file"), "").unwrap();
        assert!(ensure_private_dir(&d.join("file"), uid()).is_err());
        // a dir owned by someone else (simulated: we claim another uid)
        assert!(ensure_private_dir(&real, uid() + 1).unwrap_err().contains("not by you"));
        // a plain file where the socket goes is never removed
        fs::write(real.join(SOCK_NAME), "keep").unwrap();
        assert!(bind(&real.join(SOCK_NAME), uid()).is_err());
        assert_eq!(fs::read_to_string(real.join(SOCK_NAME)).unwrap(), "keep");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mcp_socket_tmp_fallback_is_a_random_private_dir_never_a_taken_name() {
        let d = tmp("sq");
        let env = Env { flatpak_id: None, xdg_runtime: None, tmpdir: Some(d.clone().into()), uid: uid(), macos: false };
        assert!(!private_base(&env));
        let run = Env { xdg_runtime: Some("/run/user/1000".into()), ..env.clone() };
        assert!(private_base(&run));
        // someone made the fixed name first (simulated: a link to elsewhere), and a dir with
        // a random-looking name that is not private
        let elsewhere = d.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir_for(&env)).unwrap();
        let wide = d.join(format!("opensidian-{}-AAAAAA", uid()));
        fs::create_dir(&wide).unwrap();
        fs::set_permissions(&wide, fs::Permissions::from_mode(0o755)).unwrap();
        // the app still gets a socket dir of its own: random, 0700, ours
        let s = serve_dir(&env).unwrap();
        assert!(s.starts_with(&d) && s != dir_for(&env) && s != wide, "{}", s.display());
        assert_eq!(fs::symlink_metadata(&s).unwrap().mode() & 0o777, 0o700);
        let l = bind(&s.join(sock_name(Some("0123456789abcdef"))), uid()).unwrap();
        // the bridge and the claim command look there and only there
        assert_eq!(dirs_to_try(&env), vec![s.clone()]);
        // a second app keeps the live dir and makes its own
        let s2 = serve_dir(&env).unwrap();
        assert!(s2 != s && s.exists());
        // with nobody serving, old dirs (and their stale sockets) go on the next start
        drop(l);
        let s3 = serve_dir(&env).unwrap();
        assert!(!s.exists() && !s2.exists() && s3.exists());
        // what others made is left alone
        assert!(wide.exists() && elsewhere.exists() && fs::symlink_metadata(dir_for(&env)).is_ok());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mcp_claim_token_files_are_private_and_never_read_through_a_link() {
        assert_eq!(claim_token_name("mcp-0123456789ab.sock", Some(42)), "mcp-0123456789ab.claim-42");
        assert_eq!(claim_token_name("mcp-0123456789ab.sock", None), "mcp-0123456789ab.claim-any");
        let d = tmp("tokf");
        let f = d.join("a.claim-1");
        write_private(&f, "abc").unwrap();
        assert_eq!(fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(read_private(&f, uid(), 256).as_deref(), Some("abc"));
        assert!(read_private(&f, uid(), 2).is_none(), "over the size cap");
        assert!(read_private(&f, uid() + 1, 256).is_none(), "not owned by that uid");
        // a link is never read through
        std::os::unix::fs::symlink(&f, d.join("b.claim-1")).unwrap();
        assert!(read_private(&d.join("b.claim-1"), uid(), 256).is_none());
        // a link where the file goes is replaced, the file it points to is left alone
        let target = d.join("target");
        fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, d.join("c.claim-1")).unwrap();
        write_private(&d.join("c.claim-1"), "new").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
        assert!(fs::symlink_metadata(d.join("c.claim-1")).unwrap().file_type().is_file());
        // a process and the ones that started it, nearest first
        let me = std::process::id();
        let line = lineage(me);
        assert_eq!(line[0], me);
        #[cfg(target_os = "linux")]
        {
            let parent = ppid(me).unwrap();
            assert!(parent <= 1 || line.get(1) == Some(&parent), "{line:?}");
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mcp_socket_peer_uid_checked_and_mismatch_refused() {
        let d = tmp("peer");
        let p = d.join(SOCK_NAME);
        let l = bind(&p, uid()).unwrap();
        let _c = UnixStream::connect(&p).unwrap();
        let (s, _) = l.accept().unwrap();
        let (u, pid) = peer(&s).unwrap();
        assert_eq!(u, uid());
        #[cfg(target_os = "linux")]
        assert_eq!(pid, Some(std::process::id()));
        let _ = pid;
        assert!(peer_check(&s, uid()).is_ok());
        // a peer whose uid is not ours is refused (we compare against another uid)
        let e = peer_check(&s, uid().wrapping_add(1)).unwrap_err();
        assert!(e.contains("refused a connection from uid"), "{e}");
        // the bridge refuses a socket not owned by the current user
        assert!(check_owner(&p, uid().wrapping_add(1)).unwrap_err().contains("not by you"));
        let _ = fs::remove_dir_all(&d);
    }
}
