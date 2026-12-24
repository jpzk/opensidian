// SPDX-License-Identifier: GPL-3.0-or-later
//! web-dev-server — DEV-ONLY static server + live-reload channel for
//! scripts/web-dev.sh. std only: compiled with a plain `rustc` call by
//! web-dev.sh into its state dir. It is not a workspace member, not in
//! Cargo.lock, and no release artifact contains it.
//!
//!   web-dev-server --dir DIST --port N --gen FILE --csp CSP [--bind ADDR]
//!
//! - binds loopback ONLY (127.0.0.1 / ::1 / localhost); anything else exits 2;
//! - serves DIST only if it carries the dev marker file (.opensidian-dev), so it
//!   cannot be pointed at a release dist by mistake;
//! - GET/HEAD; Content-Type by extension (.wasm = application/wasm), the CSP
//!   header (same policy as the meta tag), Cache-Control: no-store;
//! - a path that leaves DIST (`..`, an encoded `/` `\` or NUL, a symlink that
//!   resolves outside) is refused with 403 and logged `[web-dev] refused`;
//! - GET /__dev/reload[?since=G]: the reload generation G (the number in FILE,
//!   which web-dev.sh bumps after every sync). With since=G equal to the current
//!   one it long-polls up to 25 s, so a change wakes the page within ~100 ms.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const MARKER_FILE: &str = ".opensidian-dev";
const MARKER: &str = "OPENSIDIAN_WEB_DEV_NOT_FOR_RELEASE";
const POLL: Duration = Duration::from_millis(100);
const LONG_POLL: Duration = Duration::from_secs(25);

struct Gen {
    v: Mutex<u64>,
    cv: Condvar,
}

fn die(m: &str) -> ! {
    eprintln!("[web-dev] {m}");
    std::process::exit(2)
}

fn mime(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "wasm" => "application/wasm",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "txt" | "ftl" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// URL path -> path relative to the dist, or None = refuse (403).
/// Decoding happens once; an encoded '/', '\' or NUL, a bad escape, or a
/// '..'/'.'/empty segment after decoding is refused, never normalised.
fn rel_path(raw: &str) -> Option<PathBuf> {
    let b = raw.as_bytes();
    if b.first() != Some(&b'/') {
        return None;
    }
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = hex(*b.get(i + 1)?)?;
            let l = hex(*b.get(i + 2)?)?;
            let c = h * 16 + l;
            if c == b'/' || c == b'\\' || c == 0 {
                return None;
            }
            out.push(c);
            i += 3;
        } else {
            if b[i] == b'\\' || b[i] == 0 {
                return None;
            }
            out.push(b[i]);
            i += 1;
        }
    }
    let s = String::from_utf8(out).ok()?;
    let mut rel = PathBuf::new();
    let t = &s[1..];
    if t.is_empty() || t.ends_with('/') {
        // a directory: its index.html
        for seg in t.split('/').filter(|x| !x.is_empty()) {
            if seg == ".." || seg == "." {
                return None;
            }
            rel.push(seg);
        }
        rel.push("index.html");
        return Some(rel);
    }
    for seg in t.split('/') {
        if seg.is_empty() || seg == ".." || seg == "." {
            return None;
        }
        rel.push(seg);
    }
    Some(rel)
}

fn respond(s: &mut TcpStream, code: u16, reason: &str, ctype: &str, csp: &str, body: &[u8], head: bool) {
    let h = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: {csp}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(h.as_bytes());
    if !head {
        let _ = s.write_all(body);
    }
    let _ = s.flush();
}

fn handle(mut s: TcpStream, root: &Path, csp: &str, gen: &Gen) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut r = BufReader::new(match s.try_clone() {
        Ok(c) => c,
        Err(_) => return,
    });
    let mut line = String::new();
    if r.by_ref().take(8192).read_line(&mut line).is_err() {
        return;
    }
    // drain the headers (bounded)
    let mut n = 0usize;
    loop {
        let mut h = String::new();
        match r.by_ref().take(8192).read_line(&mut h) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
        if h == "\r\n" || h == "\n" || n > 65536 {
            break;
        }
    }
    let mut it = line.split_whitespace();
    let (method, target) = match (it.next(), it.next()) {
        (Some(m), Some(t)) => (m, t),
        _ => return respond(&mut s, 400, "Bad Request", "text/plain", csp, b"bad request\n", false),
    };
    let head = method == "HEAD";
    if method != "GET" && !head {
        return respond(&mut s, 405, "Method Not Allowed", "text/plain", csp, b"GET/HEAD only\n", head);
    }
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };
    if path == "/__dev/reload" {
        let since = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("since="))
            .and_then(|v| v.parse::<u64>().ok());
        let mut g = gen.v.lock().unwrap();
        if let Some(since) = since {
            let end = Instant::now() + LONG_POLL;
            while *g == since {
                let now = Instant::now();
                if now >= end {
                    break;
                }
                g = gen.cv.wait_timeout(g, end - now).unwrap().0;
            }
        }
        let body = format!("{}\n", *g);
        drop(g);
        return respond(&mut s, 200, "OK", "text/plain; charset=utf-8", csp, body.as_bytes(), head);
    }
    let rel = match rel_path(path) {
        Some(r) => r,
        None => {
            eprintln!("[web-dev] refused {path:?} (403)");
            return respond(&mut s, 403, "Forbidden", "text/plain", csp, b"forbidden\n", head);
        }
    };
    let full = match std::fs::canonicalize(root.join(&rel)) {
        Ok(p) => p,
        Err(_) => return respond(&mut s, 404, "Not Found", "text/plain", csp, b"not found\n", head),
    };
    if !full.starts_with(root) {
        eprintln!("[web-dev] refused {path:?} -> {} leaves the dist (403)", full.display());
        return respond(&mut s, 403, "Forbidden", "text/plain", csp, b"forbidden\n", head);
    }
    if full.file_name().and_then(|n| n.to_str()) == Some(MARKER_FILE) {
        return respond(&mut s, 404, "Not Found", "text/plain", csp, b"not found\n", head);
    }
    match std::fs::read(&full) {
        Ok(b) if full.is_file() => respond(&mut s, 200, "OK", mime(&full), csp, &b, head),
        _ => respond(&mut s, 404, "Not Found", "text/plain", csp, b"not found\n", head),
    }
}

fn read_gen(f: &Path) -> Option<u64> {
    std::fs::read_to_string(f).ok()?.trim().parse().ok()
}

fn main() {
    let mut dir = None;
    let mut port: u16 = 8080;
    let mut bind = String::from("127.0.0.1");
    let mut genf = None;
    let mut csp = None;
    let mut a = std::env::args().skip(1);
    while let Some(k) = a.next() {
        let v = a.next().unwrap_or_else(|| die(&format!("{k}: missing value")));
        match k.as_str() {
            "--dir" => dir = Some(PathBuf::from(v)),
            "--port" => port = v.parse().unwrap_or_else(|_| die("--port: not a port")),
            "--bind" => bind = v,
            "--gen" => genf = Some(PathBuf::from(v)),
            "--csp" => csp = Some(v),
            _ => die(&format!("unknown argument {k}")),
        }
    }
    let ip: IpAddr = match bind.as_str() {
        "localhost" => IpAddr::V4(Ipv4Addr::LOCALHOST),
        "::1" | "[::1]" => IpAddr::V6(Ipv6Addr::LOCALHOST),
        b => b.parse().unwrap_or_else(|_| die(&format!("--bind {b}: not an IP address"))),
    };
    if !ip.is_loopback() {
        die(&format!("refusing to bind {ip}: the dev server binds loopback only (127.0.0.1, ::1)"));
    }
    let dir = dir.unwrap_or_else(|| die("--dir DIST is required"));
    let root = std::fs::canonicalize(&dir).unwrap_or_else(|e| die(&format!("--dir {}: {e}", dir.display())));
    match std::fs::read_to_string(root.join(MARKER_FILE)) {
        Ok(m) if m.contains(MARKER) => {}
        _ => die(&format!("{} has no dev marker {MARKER_FILE}: not a web-dev dist, refusing to serve it", root.display())),
    }
    let genf = genf.unwrap_or_else(|| die("--gen FILE is required"));
    let csp: &'static str = Box::leak(csp.unwrap_or_else(|| die("--csp is required")).into_boxed_str());
    if csp.contains('\r') || csp.contains('\n') {
        die("--csp: no line breaks");
    }
    let root: &'static Path = Box::leak(root.into_boxed_path());
    let gen = Arc::new(Gen { v: Mutex::new(read_gen(&genf).unwrap_or(0)), cv: Condvar::new() });
    {
        let gen = gen.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(POLL);
            if let Some(n) = read_gen(&genf) {
                let mut g = gen.v.lock().unwrap();
                if *g != n {
                    *g = n;
                    gen.cv.notify_all();
                }
            }
        });
    }
    let l = TcpListener::bind(SocketAddr::new(ip, port)).unwrap_or_else(|e| die(&format!("bind {ip}:{port}: {e}")));
    let shown = if ip.is_ipv6() { format!("[{ip}]") } else { ip.to_string() };
    eprintln!("[web-dev] {MARKER}: serving {} on http://{shown}:{port}/", root.display());
    for c in l.incoming() {
        let Ok(c) = c else { continue };
        // defence in depth: the bind is loopback, so is every peer
        if !c.peer_addr().map(|p| p.ip().is_loopback()).unwrap_or(false) {
            continue;
        }
        let gen = gen.clone();
        std::thread::spawn(move || handle(c, root, csp, &gen));
    }
}
