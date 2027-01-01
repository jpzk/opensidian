// SPDX-License-Identifier: GPL-3.0-or-later
/* `opensidian --mcp` and `opensidian claim` (design/mcp-design.md §2, §9, §11.9, §13.1).

   Both run BEFORE any tauri / GTK / AppKit setup (main.rs dispatches on argv first): no
   window, no Dock icon, no webview. Neither ever starts the app.

   --mcp is a pure byte relay stdio <-> the app's socket. It does not parse, rewrite or
   act on anything the server sends: no shell, no URL opening. It exits with a clear
   message when agent access is off, when the app is not running, and when the socket is
   not owned by the current user.

   claim sends one line, {"opensidian_claim": {...}} (not MCP), to the app that has the
   file's vault open: "the file at <path> with content hash H was written by me". When no
   running app takes it, the claim is spooled as one 0600 file under
   <app data>/provenance/spool/ (0700) and matched by hash on the app's next start. A
   claim can only ever label text as agent-written (mcp-core provenance rules). */
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

/// the first-line key of a claim request on the socket (anything else is MCP)
pub const CLAIM_KEY: &str = "opensidian_claim";
pub const SPOOL_DIR: &str = "provenance/spool";

pub const EXIT_OFF: i32 = 2;
pub const EXIT_NOT_RUNNING: i32 = 3;
pub const EXIT_REFUSED: i32 = 4;
pub const EXIT_USAGE: i32 = 64;

/// #563: MCP is switched per vault (Settings › MCP › "MCP for this vault"); the refusal names the
/// vault the agent asked for (or says no vault is on) and the real place to turn it on
pub fn off_msg(vault: Option<&Path>) -> String {
    const WHERE: &str = "open that vault in opensidian and turn on Settings › MCP › \"MCP for this vault\".";
    match vault {
        Some(v) => {
            let name = v.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| v.display().to_string());
            format!("opensidian: MCP is off for the vault \"{name}\" ({}) — {WHERE}", v.display())
        }
        None => format!("opensidian: MCP is off for every vault — open a vault in opensidian and turn on Settings › MCP › \"MCP for this vault\"."),
    }
}

/// a claim as the CLI sends it and the spool keeps it
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClaimReq {
    /// absolute, canonical path of the file
    pub path: String,
    /// sha256 hex of the file's bytes when the claim was made
    pub hash: String,
    pub client: String,
    pub note: Option<String>,
    pub at_ms: u64,
}

pub const CLIENT_MAX: usize = 64;
pub const NOTE_MAX: usize = 200;

/// the spool keeps at most this many claims: more are refused when spooling and
/// dropped when the spool is read
pub const SPOOL_MAX: usize = 1000;
/// largest spooled claim file
pub const SPOOL_FILE_MAX: u64 = 16 * 1024;
/// a spooled claim that no app took within this time is dropped
pub const SPOOL_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 3600);

fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect()
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub fn sha256_hex(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// the socket the bridge talks to: the default one, or the one of `--vault <path>`
pub fn bridge_sock(dir: &Path, vault: Option<&Path>) -> PathBuf {
    dir.join(super::sock::sock_name(vault.map(crate::filehist::vault_id).as_deref()))
}

mod imp {
    use super::*;
    #[cfg(windows)]
    use super::super::sock::SockStream as UnixStream;
    #[cfg(unix)]
    use std::os::unix::net::UnixStream;

    /// What the bridge needs to know, read by main before anything else.
    pub struct BridgeCfg {
        pub access_on: bool,
        /// the vault named with --vault (None = any served vault); named in the refusal
        pub vault: Option<PathBuf>,
        pub sock: PathBuf,
        pub uid: u32,
    }

    /// The relay: stdin -> socket on a thread (socket write side shut at stdin EOF),
    /// socket -> stdout here, flushed per read. Returns when the server closes.
    pub fn relay(sock: UnixStream, mut stdin: impl Read + Send + 'static, stdout: &mut dyn Write) -> std::io::Result<()> {
        let mut up = sock.try_clone()?;
        std::thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if up.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = up.shutdown(std::net::Shutdown::Write);
        });
        let mut down = sock;
        let mut buf = [0u8; 16 * 1024];
        loop {
            match down.read(&mut buf) {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    stdout.write_all(&buf[..n])?;
                    stdout.flush()?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// `opensidian --mcp`: the exit code (0 = the server closed the session)
    pub fn bridge(c: &BridgeCfg, stdin: impl Read + Send + 'static, stdout: &mut dyn Write, err: &mut dyn Write) -> i32 {
        if !c.access_on {
            let _ = writeln!(err, "{}", off_msg(c.vault.as_deref()));
            return EXIT_OFF;
        }
        if !super::super::sock::exists(&c.sock) {
            let _ = writeln!(
                err,
                "opensidian: the app is not running (no agent socket at {}). Start opensidian and open your vault, then connect again.",
                c.sock.display()
            );
            return EXIT_NOT_RUNNING;
        }
        if let Err(e) = super::super::sock::check_owner(&c.sock, c.uid) {
            let _ = writeln!(err, "opensidian: refusing the agent socket: {e}.");
            return EXIT_REFUSED;
        }
        let s = match UnixStream::connect(&c.sock) {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(err, "opensidian: the app is not running ({}: {e}). Start opensidian and open your vault.", c.sock.display());
                return EXIT_NOT_RUNNING;
            }
        };
        match relay(s, stdin, stdout) {
            Ok(()) => 0,
            Err(e) => {
                let _ = writeln!(err, "opensidian: agent connection lost: {e}");
                1
            }
        }
    }

    /// argv after `--mcp`: optional `--vault <path>`
    pub fn main_mcp(cfg: &serde_json::Value, args: &[std::ffi::OsString]) -> i32 {
        let mut vault = None;
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.to_str() {
                Some("--vault") => match it.next() {
                    Some(p) => vault = Some(PathBuf::from(p)),
                    None => return usage("--vault needs a path"),
                },
                _ => return usage(&format!("unknown argument {a:?}")),
            }
        }
        let env = super::super::sock::Env::current();
        let access = super::super::cfg::Access::from_cfg(cfg);
        // a named vault: its own switch (an early, friendly answer; the app decides anyway)
        let access_on = match vault.as_deref() {
            Some(v) => access.served(&super::super::cfg::Key::of(v)),
            None => access.any_served(),
        };
        let c = BridgeCfg {
            access_on,
            vault: vault.clone(),
            // the first dir that has this socket (a random tmp dir may be one of several)
            sock: super::super::sock::dirs_to_try(&env)
                .iter()
                .map(|d| bridge_sock(d, vault.as_deref()))
                .find(|p| super::super::sock::exists(p))
                .unwrap_or_else(|| bridge_sock(&super::super::sock::dir_for(&env), vault.as_deref())),
            uid: env.uid,
        };
        bridge(&c, std::io::stdin(), &mut std::io::stdout().lock(), &mut std::io::stderr())
    }

    fn usage(why: &str) -> i32 {
        eprintln!("opensidian: {why}\nusage: opensidian --mcp [--vault PATH]\n       opensidian claim PATH [--client NAME] [--note TEXT]");
        EXIT_USAGE
    }

    #[derive(Debug, PartialEq, Eq)]
    pub enum ClaimOutcome {
        Sent,
        Spooled(PathBuf),
    }

    /// offer `req` to every running opensidian (each answers for its own vault only);
    /// nobody takes it -> spool it
    pub fn claim(req: &ClaimReq, sock_dir: &Path, uid: u32, spool_dir: &Path) -> Result<ClaimOutcome, String> {
        claim_in(req, &[sock_dir.to_path_buf()], uid, spool_dir)
    }

    /// `claim` over several socket dirs (the random tmp dirs of ours)
    pub fn claim_in(req: &ClaimReq, sock_dirs: &[PathBuf], uid: u32, spool_dir: &Path) -> Result<ClaimOutcome, String> {
        let line = serde_json::json!({ CLAIM_KEY: req }).to_string() + "\n";
        let mut socks: Vec<PathBuf> = sock_dirs
            .iter()
            .flat_map(|d| super::super::sock::list(d))
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("mcp-") && n.ends_with(".sock")))
            .collect();
        socks.sort();
        for p in socks {
            if super::super::sock::check_owner(&p, uid).is_err() {
                continue;
            }
            let Ok(mut s) = UnixStream::connect(&p) else { continue };
            let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let _ = s.set_write_timeout(Some(std::time::Duration::from_secs(5)));
            if s.write_all(line.as_bytes()).is_err() {
                continue;
            }
            let mut ans = String::new();
            if BufReader::new(&s).take(4096).read_line(&mut ans).is_err() {
                continue;
            }
            if serde_json::from_str::<serde_json::Value>(&ans).ok().and_then(|v| v["ok"].as_bool()) == Some(true) {
                return Ok(ClaimOutcome::Sent);
            }
        }
        spool(req, spool_dir).map(ClaimOutcome::Spooled)
    }

    /// the `*.json` names in the spool dir, sorted
    fn spool_names(spool_dir: &Path) -> Vec<std::ffi::OsString> {
        let mut v: Vec<std::ffi::OsString> = std::fs::read_dir(spool_dir)
            .map(|rd| rd.flatten().map(|e| e.file_name()).filter(|n| Path::new(n).extension().is_some_and(|x| x == "json")).collect())
            .unwrap_or_default();
        v.sort();
        v
    }

    /// one claim as one new 0600 file in the 0700 spool dir (refused when the spool is full)
    pub fn spool(req: &ClaimReq, spool_dir: &Path) -> Result<PathBuf, String> {
        super::super::sock::ensure_private_dir(spool_dir, super::super::sock::uid())?;
        if spool_names(spool_dir).len() >= SPOOL_MAX {
            return Err(format!("spool is full ({SPOOL_MAX} claims wait for an app to take them)"));
        }
        let body = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        for n in 0..100u32 {
            let p = spool_dir.join(format!("claim-{}-{}-{n}.json", req.at_ms, std::process::id()));
            match super::super::sock::create_private(&p) {
                Ok(mut f) => {
                    f.write_all(&body).map_err(|e| format!("spool {}: {e}", p.display()))?;
                    return Ok(p);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("spool {}: {e}", p.display())),
            }
        }
        Err("spool: no free file name".into())
    }

    /// every spooled claim (path of its file, claim), oldest first, at most SPOOL_MAX.
    /// Each file is opened without following a link and without blocking, and must be a
    /// regular file of at most SPOOL_FILE_MAX bytes. Anything else, unreadable files,
    /// claims older than SPOOL_TTL and files over the count are removed and logged.
    pub fn read_spool(spool_dir: &Path) -> Vec<(PathBuf, ClaimReq)> {
        let names = spool_names(spool_dir);
        if names.is_empty() {
            return Vec::new();
        }
        let discard = |n: &std::ffi::OsStr, why: &str| {
            eprintln!("[agent] spooled claim {}: {why}, dropped", Path::new(n).display());
            let _ = std::fs::remove_file(spool_dir.join(n));
        };
        let v = match crate::vaultfs::Vault::open(spool_dir) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[agent] spool {}: {e}", spool_dir.display());
                return Vec::new();
            }
        };
        let now = std::time::SystemTime::now();
        let mut out = Vec::new();
        for (i, n) in names.iter().map(|n| n.as_os_str()).enumerate() {
            if i >= SPOOL_MAX {
                discard(n, "over the spool limit");
                continue;
            }
            let f = match v.open_read(Path::new(n)) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    discard(n, &e.to_string());
                    continue;
                }
            };
            let old = f.metadata().and_then(|m| m.modified()).ok().and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age > SPOOL_TTL);
            if old {
                discard(n, "expired unmatched");
                continue;
            }
            match crate::vaultfs::read_fd(f, SPOOL_FILE_MAX).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice::<ClaimReq>(&b).map_err(|e| e.to_string())) {
                Ok(c) => out.push((spool_dir.join(n), c)),
                Err(e) => discard(n, &e),
            }
        }
        out.sort_by_key(|(_, c)| c.at_ms);
        out
    }

    /// argv after `claim`: PATH [--client NAME] [--note TEXT]
    pub fn main_claim(home: &Path, args: &[std::ffi::OsString]) -> i32 {
        let (mut path, mut client, mut note) = (None, None, None);
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.to_str() {
                Some("--client") => client = it.next().and_then(|s| s.to_str()).map(|s| opensidian_mcp_core::names::shown_name(s, CLIENT_MAX)),
                Some("--note") => note = it.next().and_then(|s| s.to_str()).map(|s| clean(s, NOTE_MAX)),
                _ if path.is_none() => path = Some(PathBuf::from(a)),
                _ => return usage(&format!("unexpected argument {a:?}")),
            }
        }
        let Some(path) = path else { return usage("claim needs a PATH") };
        let abs = match std::fs::canonicalize(&path) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("opensidian: claim {}: {e}", path.display());
                return 1;
            }
        };
        // #250: the claimed file is a vault note (the app hashes it with p_read under the
        // same cap): read the canonical leaf through vaultfs, held by its parent dir, so a
        // symlink, FIFO, device or oversized leaf is refused instead of followed/hashed
        let (dir, leaf) = match (abs.parent(), abs.file_name()) {
            (Some(d), Some(n)) => (d, Path::new(n)),
            _ => {
                eprintln!("opensidian: claim {}: not a file", abs.display());
                return 1;
            }
        };
        let bytes = match crate::vaultfs::read(dir, leaf, super::super::host::READ_CAP) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("opensidian: claim {}: {e}", abs.display());
                return 1;
            }
        };
        let req = ClaimReq {
            path: abs.display().to_string(),
            hash: sha256_hex(&bytes),
            client: client.filter(|c| !c.is_empty()).unwrap_or_else(|| "agent".into()),
            note: note.filter(|n| !n.is_empty()),
            at_ms: now_ms(),
        };
        let env = super::super::sock::Env::current();
        match claim_in(&req, &super::super::sock::dirs_to_try(&env), env.uid, &spool_dir(home)) {
            Ok(ClaimOutcome::Sent) => 0,
            Ok(ClaimOutcome::Spooled(p)) => {
                eprintln!("opensidian: no running opensidian has this vault open; claim kept in {} for its next start", p.display());
                0
            }
            Err(e) => {
                eprintln!("opensidian: claim: {e}");
                1
            }
        }
    }
}

pub use imp::*;

/// <app data>/provenance/spool
pub fn spool_dir(home: &Path) -> PathBuf {
    home.join(crate::migrate::NEW_DATA).join(SPOOL_DIR)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::net::UnixListener;

    fn tmp(tag: &str) -> PathBuf {
        let d = PathBuf::from("/tmp").join(format!("obr-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        fs::set_permissions(&d, fs::Permissions::from_mode(0o700)).unwrap();
        d
    }

    #[test]
    fn mcp_bridge_exits_when_access_is_off() {
        let d = tmp("off");
        let c = BridgeCfg { access_on: false, vault: None, sock: d.join("mcp.sock"), uid: crate::mcp::sock::uid() };
        // a listening socket does not matter: access off is checked first
        let _l = UnixListener::bind(&c.sock).unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let rc = bridge(&c, std::io::empty(), &mut out, &mut err);
        assert_eq!(rc, EXIT_OFF);
        assert!(out.is_empty());
        let e = String::from_utf8(err).unwrap();
        // #563: the refusal names the real place (Settings › MCP › "MCP for this vault"), no stale name
        assert!(e.contains("MCP is off for every vault") && e.contains("Settings › MCP › \"MCP for this vault\""), "{e}");
        assert!(!e.contains("Agent access"), "{e}");
        // a named vault (--vault): the refusal names that vault
        let v = d.join("Work Notes");
        let c = BridgeCfg { vault: Some(v.clone()), ..c };
        let mut err = Vec::new();
        assert_eq!(bridge(&c, std::io::empty(), &mut out, &mut err), EXIT_OFF);
        let e = String::from_utf8(err).unwrap();
        assert!(e.contains("MCP is off for the vault \"Work Notes\"") && e.contains(&v.display().to_string()), "{e}");
        assert!(e.contains("Settings › MCP › \"MCP for this vault\"") && !e.contains("Agent access"), "{e}");
        assert!(out.is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mcp_bridge_exits_when_app_not_running_or_socket_foreign() {
        let d = tmp("norun");
        let uid = crate::mcp::sock::uid();
        let c = BridgeCfg { access_on: true, vault: None, sock: d.join("mcp.sock"), uid };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(bridge(&c, std::io::empty(), &mut out, &mut err), EXIT_NOT_RUNNING);
        assert!(String::from_utf8(err).unwrap().contains("not running"));
        // a stale socket file (nobody listening) is "not running" too
        drop(UnixListener::bind(&c.sock).unwrap());
        let mut err = Vec::new();
        assert_eq!(bridge(&c, std::io::empty(), &mut out, &mut err), EXIT_NOT_RUNNING);
        // a socket owned by someone else (simulated by another uid) is refused, never relayed
        let _l = { fs::remove_file(&c.sock).unwrap(); UnixListener::bind(&c.sock).unwrap() };
        let c2 = BridgeCfg { uid: uid + 1, ..c };
        let mut err = Vec::new();
        assert_eq!(bridge(&c2, std::io::empty(), &mut out, &mut err), EXIT_REFUSED);
        assert!(String::from_utf8(err).unwrap().contains("not by you"));
        assert!(out.is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mcp_bridge_relays_bytes_unchanged_both_ways() {
        let d = tmp("relay");
        let p = d.join("mcp.sock");
        let l = UnixListener::bind(&p).unwrap();
        // the "server": reads until EOF, answers with what it got reversed + odd bytes
        let srv = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut got = Vec::new();
            s.read_to_end(&mut got).unwrap();
            let mut back: Vec<u8> = got.iter().rev().copied().collect();
            back.extend_from_slice(b"\x00\xff{\"x\":1}\n");
            s.write_all(&back).unwrap();
            got
        });
        let c = BridgeCfg { access_on: true, vault: None, sock: p, uid: crate::mcp::sock::uid() };
        let input: &'static [u8] = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\nnot json at all\n";
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(bridge(&c, input, &mut out, &mut err), 0, "{}", String::from_utf8_lossy(&err));
        let got = srv.join().unwrap();
        assert_eq!(got, input, "client -> server byte for byte");
        let mut want: Vec<u8> = input.iter().rev().copied().collect();
        want.extend_from_slice(b"\x00\xff{\"x\":1}\n");
        assert_eq!(out, want, "server -> client byte for byte");
        let _ = fs::remove_dir_all(&d);
    }

    fn req() -> ClaimReq {
        ClaimReq { path: "/v/a.md".into(), hash: sha256_hex(b"x"), client: "Claude Code".into(), note: Some("n".into()), at_ms: 1_800_000_000_000 }
    }

    #[test]
    fn mcp_claim_spooled_when_the_app_is_not_running() {
        let d = tmp("spool");
        let (socks, spool) = (d.join("run"), d.join("data/provenance/spool"));
        fs::create_dir_all(&socks).unwrap();
        // a stale socket of a dead app is skipped, not an error
        drop(UnixListener::bind(socks.join("mcp-0123456789ab.sock")).unwrap());
        let out = claim(&req(), &socks, crate::mcp::sock::uid(), &spool).unwrap();
        let ClaimOutcome::Spooled(f) = out else { panic!("{out:?}") };
        assert_eq!(fs::metadata(&spool).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&f).unwrap().mode() & 0o777, 0o600);
        let back = read_spool(&spool);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0], (f, req()));
        // no socket dir at all: spooled as well
        assert!(matches!(claim(&req(), &d.join("none"), crate::mcp::sock::uid(), &spool), Ok(ClaimOutcome::Spooled(_))));
        assert_eq!(read_spool(&spool).len(), 2);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mcp_claim_sent_to_the_app_that_takes_it() {
        let d = tmp("sent");
        let socks = d.join("run");
        fs::create_dir_all(&socks).unwrap();
        let mk = |name: &str, ok: bool| {
            let l = UnixListener::bind(socks.join(name)).unwrap();
            std::thread::spawn(move || {
                let (s, _) = l.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&s).read_line(&mut line).unwrap();
                (&s).write_all(format!("{{\"ok\":{ok}}}\n").as_bytes()).unwrap();
                line
            })
        };
        let other = mk("mcp-aaaaaaaaaaaa.sock", false); // another vault: says no
        let mine = mk("mcp-bbbbbbbbbbbb.sock", true);
        let spool = d.join("spool");
        assert_eq!(claim(&req(), &socks, crate::mcp::sock::uid(), &spool), Ok(ClaimOutcome::Sent));
        for h in [other, mine] {
            let v: serde_json::Value = serde_json::from_str(&h.join().unwrap()).unwrap();
            assert_eq!(serde_json::from_value::<ClaimReq>(v[CLAIM_KEY].clone()).unwrap(), req());
        }
        assert!(!spool.exists(), "nothing spooled");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mcp_claim_spool_reads_regular_files_only_and_never_hangs() {
        use std::os::unix::ffi::OsStrExt;
        // read_spool on another thread; None when it does not return within 5 s
        let read_spool_within = |dir: &Path| {
            let (tx, rx) = std::sync::mpsc::channel();
            let s = dir.to_path_buf();
            std::thread::spawn(move || {
                let _ = tx.send(read_spool(&s));
            });
            rx.recv_timeout(std::time::Duration::from_secs(5)).ok()
        };
        let d = tmp("spoolfifo");
        let sp = d.join("spool");
        let good = spool(&req(), &sp).unwrap();
        // a claim file outside the spool, reached through a link, is never read
        let outside = d.join("outside.json");
        let far = ClaimReq { path: "/v/far.md".into(), ..req() };
        fs::write(&outside, serde_json::to_vec(&far).unwrap()).unwrap();
        std::os::unix::fs::symlink(&outside, sp.join("link.json")).unwrap();
        // a FIFO nobody writes to
        let fifo = sp.join("fifo.json");
        let c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let back = read_spool_within(&sp).expect("reading the spool must not hang");
        assert_eq!(back, vec![(good.clone(), req())], "only the regular claim file");
        assert!(outside.exists(), "the link target is left alone");
        let again = read_spool_within(&sp).expect("second read must not hang");
        assert_eq!(again.len(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    /// #250 (read250-rec): `opensidian claim PATH` hashes the file through vaultfs: a FIFO,
    /// a device or a file over the app's read cap is refused (exit 1, nothing spooled) and
    /// never hangs or fills memory
    #[test]
    fn mcp_claim_reads_the_claimed_file_through_vaultfs() {
        use std::os::unix::ffi::OsStrExt;
        let d = tmp("claimfs");
        let home = d.join("home");
        let fifo = d.join("fifo.md");
        let c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let big = d.join("big.md");
        fs::File::create(&big).unwrap().set_len(crate::mcp::host::READ_CAP + 1).unwrap();
        for p in [fifo.clone(), PathBuf::from("/dev/zero"), big.clone()] {
            let (tx, rx) = std::sync::mpsc::channel();
            let (h, a) = (home.clone(), vec![p.clone().into_os_string()]);
            std::thread::spawn(move || {
                let _ = tx.send(main_claim(&h, &a));
            });
            let rc = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap_or_else(|_| panic!("claim {} hung", p.display()));
            assert_eq!(rc, 1, "claim {} must be refused", p.display());
        }
        assert!(!spool_dir(&home).exists(), "a refused claim is never spooled");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mcp_claim_spool_is_capped_in_count() {
        let d = tmp("spoolcap");
        let sp = d.join("spool");
        for i in 0..1000u64 {
            spool(&ClaimReq { at_ms: req().at_ms + i, ..req() }, &sp).unwrap();
        }
        assert!(spool(&req(), &sp).is_err(), "a full spool refuses one more claim");
        assert_eq!(read_spool(&sp).len(), 1000);
        // files put there by hand over the cap are not all read on start
        for i in 0..200u64 {
            fs::write(sp.join(format!("x-{i}.json")), serde_json::to_vec(&req()).unwrap()).unwrap();
        }
        assert_eq!(read_spool(&sp).len(), 1000);
        let left = fs::read_dir(&sp).unwrap().count();
        assert!(left <= 1000, "{left} files left in the spool");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mcp_claim_spool_drops_claims_nobody_took_for_a_month() {
        let d = tmp("spoolttl");
        let sp = d.join("spool");
        let fresh = spool(&req(), &sp).unwrap();
        let stale = spool(&ClaimReq { path: "/v/old.md".into(), ..req() }, &sp).unwrap();
        let t = std::time::SystemTime::now() - std::time::Duration::from_secs(31 * 24 * 3600);
        fs::OpenOptions::new().write(true).open(&stale).unwrap().set_modified(t).unwrap();
        assert_eq!(read_spool(&sp), vec![(fresh.clone(), req())]);
        assert!(!stale.exists(), "the stale claim file is removed");
        assert!(fresh.exists());
        let _ = fs::remove_dir_all(&d);
    }
}

/// Windows: the bridge and the claim over named pipes (pipe_win.rs). The Unix module above
/// covers what only exists there (socket owners, FIFOs, links in the spool).
#[cfg(all(test, windows))]
mod win_tests {
    use super::*;
    use crate::mcp::pipe_win::{Listener, PIPE_DIR};
    use std::fs;

    /// a pipe prefix of this test, like \\.\pipe\opensidian-<SID>
    fn pipes(tag: &str) -> PathBuf {
        PathBuf::from(format!("{PIPE_DIR}opensidian-btest-{}-{tag}", std::process::id()))
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("obr-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn req() -> ClaimReq {
        ClaimReq { path: r"C:\v\a.md".into(), hash: sha256_hex(b"x"), client: "Claude Code".into(), note: None, at_ms: 1_800_000_000_000 }
    }

    #[test]
    fn mcp_bridge_on_windows_off_and_not_running() {
        let p = pipes("off").join("mcp.sock");
        let _l = Listener::bind(&p).unwrap();
        let c = BridgeCfg { access_on: false, vault: None, sock: p.clone(), uid: 0 };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(bridge(&c, std::io::empty(), &mut out, &mut err), EXIT_OFF);
        assert!(String::from_utf8(err).unwrap().contains("MCP is off for every vault"));
        let c = BridgeCfg { access_on: true, vault: None, sock: pipes("off").join("none.sock"), uid: 0 };
        let mut err = Vec::new();
        assert_eq!(bridge(&c, std::io::empty(), &mut out, &mut err), EXIT_NOT_RUNNING);
        assert!(String::from_utf8(err).unwrap().contains("not running"));
        assert!(out.is_empty());
    }

    #[test]
    fn mcp_bridge_on_windows_relays_bytes_unchanged_both_ways() {
        let p = pipes("relay").join("mcp.sock");
        let l = Listener::bind(&p).unwrap();
        // the "server": reads one line, answers with it reversed + odd bytes, then closes
        let srv = std::thread::spawn(move || {
            let s = l.accept().unwrap();
            let mut got = String::new();
            BufReader::new(&s).read_line(&mut got).unwrap();
            let mut back: Vec<u8> = got.bytes().rev().collect();
            back.extend_from_slice(b"\x00\xff{\"x\":1}\n");
            (&s).write_all(&back).unwrap();
            got
        });
        let c = BridgeCfg { access_on: true, vault: None, sock: p, uid: 0 };
        let input: &'static [u8] = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
        // stdin stays open (a pipe has no half close): the server closing ends the relay
        let stdin = std::io::Read::chain(input, BlockForever);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(bridge(&c, stdin, &mut out, &mut err), 0, "{}", String::from_utf8_lossy(&err));
        assert_eq!(srv.join().unwrap().as_bytes(), input, "client -> server byte for byte");
        let mut want: Vec<u8> = input.iter().rev().copied().collect();
        want.extend_from_slice(b"\x00\xff{\"x\":1}\n");
        assert_eq!(out, want, "server -> client byte for byte");
    }

    /// a stdin that never ends (the agent keeps it open)
    struct BlockForever;
    impl Read for BlockForever {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            std::thread::sleep(std::time::Duration::from_secs(3600));
            Ok(0)
        }
    }

    #[test]
    fn mcp_claim_on_windows_sent_to_the_app_that_takes_it() {
        let dir = pipes("sent");
        let mk = |name: &str, ok: bool| {
            let l = Listener::bind(dir.join(name)).unwrap();
            std::thread::spawn(move || {
                let s = l.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&s).read_line(&mut line).unwrap();
                (&s).write_all(format!("{{\"ok\":{ok}}}\n").as_bytes()).unwrap();
                line
            })
        };
        let other = mk("mcp-aaaaaaaaaaaa.sock", false); // another vault: says no
        let mine = mk("mcp-bbbbbbbbbbbb.sock", true);
        let spool = tmp("sent").join("spool");
        assert_eq!(claim(&req(), &dir, 0, &spool), Ok(ClaimOutcome::Sent));
        for h in [other, mine] {
            let v: serde_json::Value = serde_json::from_str(&h.join().unwrap()).unwrap();
            assert_eq!(serde_json::from_value::<ClaimReq>(v[CLAIM_KEY].clone()).unwrap(), req());
        }
        assert!(!spool.exists(), "nothing spooled");
    }

    #[test]
    fn mcp_claim_on_windows_spooled_when_the_app_is_not_running() {
        let d = tmp("spool");
        let sp = d.join("spool");
        let out = claim(&req(), &pipes("nobody"), 0, &sp).unwrap();
        let ClaimOutcome::Spooled(f) = out else { panic!("{out:?}") };
        assert_eq!(read_spool(&sp), vec![(f, req())]);
        let _ = fs::remove_dir_all(&d);
    }
}
