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
#[cfg(unix)]
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

/// the first-line key of a claim request on the socket (anything else is MCP)
pub const CLAIM_KEY: &str = "opensidian_claim";
pub const SPOOL_DIR: &str = "provenance/spool";

pub const EXIT_OFF: i32 = 2;
pub const EXIT_NOT_RUNNING: i32 = 3;
pub const EXIT_REFUSED: i32 = 4;
pub const EXIT_USAGE: i32 = 64;

pub const OFF_MSG: &str = "opensidian: Agent access is off — enable it in opensidian Settings › Agent access.";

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

#[cfg(unix)]
mod imp {
    use super::*;
    use std::os::unix::net::UnixStream;

    /// What the bridge needs to know, read by main before anything else.
    pub struct BridgeCfg {
        pub access_on: bool,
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
            let _ = writeln!(err, "{OFF_MSG}");
            return EXIT_OFF;
        }
        if std::fs::symlink_metadata(&c.sock).is_err() {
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
            None => access.enabled,
        };
        let c = BridgeCfg {
            access_on,
            sock: bridge_sock(&super::super::sock::dir_for(&env), vault.as_deref()),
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
        let line = serde_json::json!({ CLAIM_KEY: req }).to_string() + "\n";
        let mut socks: Vec<PathBuf> = std::fs::read_dir(sock_dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("mcp-") && n.ends_with(".sock")))
                    .collect()
            })
            .unwrap_or_default();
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

    /// one claim as one new 0600 file in the 0700 spool dir
    pub fn spool(req: &ClaimReq, spool_dir: &Path) -> Result<PathBuf, String> {
        use std::os::unix::fs::OpenOptionsExt;
        super::super::sock::ensure_private_dir(spool_dir, super::super::sock::uid())?;
        let body = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        for n in 0..100u32 {
            let p = spool_dir.join(format!("claim-{}-{}-{n}.json", req.at_ms, std::process::id()));
            match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&p) {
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

    /// every spooled claim (path of its file, claim); unreadable files are skipped
    pub fn read_spool(spool_dir: &Path) -> Vec<(PathBuf, ClaimReq)> {
        let mut out: Vec<(PathBuf, ClaimReq)> = std::fs::read_dir(spool_dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "json"))
                    .filter_map(|p| {
                        let b = std::fs::read(&p).ok().filter(|b| b.len() <= 16 * 1024)?;
                        Some((p, serde_json::from_slice(&b).ok()?))
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.sort_by_key(|(_, c)| c.at_ms);
        out
    }

    /// argv after `claim`: PATH [--client NAME] [--note TEXT]
    pub fn main_claim(home: &Path, args: &[std::ffi::OsString]) -> i32 {
        let (mut path, mut client, mut note) = (None, None, None);
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.to_str() {
                Some("--client") => client = it.next().and_then(|s| s.to_str()).map(|s| clean(s, CLIENT_MAX)),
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
        let bytes = match std::fs::read(&abs) {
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
        match claim(&req, &super::super::sock::dir_for(&env), env.uid, &spool_dir(home)) {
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

#[cfg(unix)]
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
        let c = BridgeCfg { access_on: false, sock: d.join("mcp.sock"), uid: crate::mcp::sock::uid() };
        // a listening socket does not matter: access off is checked first
        let _l = UnixListener::bind(&c.sock).unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let rc = bridge(&c, std::io::empty(), &mut out, &mut err);
        assert_eq!(rc, EXIT_OFF);
        assert!(out.is_empty());
        let e = String::from_utf8(err).unwrap();
        assert!(e.contains("Agent access is off") && e.contains("Settings › Agent access"), "{e}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mcp_bridge_exits_when_app_not_running_or_socket_foreign() {
        let d = tmp("norun");
        let uid = crate::mcp::sock::uid();
        let c = BridgeCfg { access_on: true, sock: d.join("mcp.sock"), uid };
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
        let c = BridgeCfg { access_on: true, sock: p, uid: crate::mcp::sock::uid() };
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
}
