// SPDX-License-Identifier: GPL-3.0-or-later
/* Agent access over TCP (design/mcp-design.md §2 "Transports"): MCP's Streamable HTTP
   transport on a per-vault loopback port, next to the Unix socket. Built on std::net and
   threads like the socket server, with a small strict HTTP/1.1 reader: no new crates.

   The pieces here are pure or socket-local so they can be tested alone; server.rs runs
   the listener and the sessions:
   - read_request: one request with bounded header bytes / header count / body, a
     deadline for the whole head (slow senders are cut), Content-Length bodies only
   - Gate::check: Host must name the bound address (or an allowed name), an Origin
     header is refused unless allowed, the bearer token is compared in constant time
   - Budget: native connection questions per vault, at most one open and a few a minute
   - Slots: connections per vault
   - PreAuth: connections without the token yet, a few per peer address and fewer than
     all slots, with a short deadline for their first head
   - response: no CORS headers, ever */


use super::cfg::Secret;
use std::io::{BufRead, BufReader, Read};
use std::net::{IpAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// the bounds of one connection / request (design §2 "Transports")
pub struct Limits {
    /// bytes of the request line + headers
    pub header_bytes: usize,
    /// header lines
    pub headers: usize,
    /// the body of a request without a session (initialize)
    pub body_init: usize,
    /// the body of a request in a session (a note_edit of a big note fits)
    pub body: usize,
    /// open connections per vault
    pub conns: usize,
    /// the whole head must arrive within this (slow senders are cut)
    pub head_time: Duration,
    /// the whole body must arrive within this
    pub body_time: Duration,
    /// a kept-alive connection with no next request is closed after this
    pub idle_time: Duration,
    /// native connection questions per vault and minute
    pub consent_per_min: usize,
    /// connections per vault that have not shown the token yet (fewer than conns)
    pub preauth: usize,
    /// of those, per peer address (an IPv6 peer counts by its /64)
    pub preauth_per_peer: usize,
    /// the first head of a connection without the token must arrive within this
    pub preauth_time: Duration,
}

pub const LIMITS: Limits = Limits {
    header_bytes: 16 * 1024,
    headers: 64,
    body_init: 64 * 1024,
    body: 16 * 1024 * 1024,
    conns: 16,
    head_time: Duration::from_secs(10),
    body_time: Duration::from_secs(30),
    idle_time: Duration::from_secs(60),
    consent_per_min: 6,
    preauth: 8,
    preauth_per_peer: 3,
    preauth_time: Duration::from_secs(3),
};

/// one parsed request
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    /// the request target as sent (the query is never consulted)
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    /// the first header of that name (names are case-insensitive)
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    fn count(&self, name: &str) -> usize {
        self.headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case(name)).count()
    }
    /// the path without its query
    pub fn route(&self) -> &str {
        self.path.split(['?', '#']).next().unwrap_or("")
    }
}

fn io_code(e: &std::io::Error) -> u16 {
    match e.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => 408,
        _ => 400,
    }
}

/// one line of the head (CRLF or LF), counted against `left`; Err(431) past it
fn head_line<R: Read>(r: &mut BufReader<R>, left: &mut usize) -> Result<Option<Vec<u8>>, u16> {
    let mut buf = Vec::new();
    let n = r.by_ref().take(*left as u64 + 1).read_until(b'\n', &mut buf).map_err(|e| io_code(&e))?;
    if n == 0 {
        return Ok(None);
    }
    if n > *left {
        return Err(431);
    }
    *left -= n;
    if buf.last() != Some(&b'\n') {
        return Err(400); // the head ended without its line end
    }
    buf.pop();
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(Some(buf))
}

fn token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

/// the request line and headers. Ok(None) = a clean EOF before any byte (the client closed
/// a kept-alive connection). 431 too many bytes / lines, 400 malformed, 408 the reader timed out.
pub fn read_head<R: Read>(r: &mut BufReader<R>, lim: &Limits) -> Result<Option<Request>, u16> {
    let mut left = lim.header_bytes;
    let Some(line) = head_line(r, &mut left)? else { return Ok(None) };
    let line = String::from_utf8(line).map_err(|_| 400u16)?;
    let mut parts = line.split(' ');
    let (Some(method), Some(path), Some(version), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(400);
    };
    if method.is_empty() || !method.bytes().all(token_char) || !path.starts_with('/') || path.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err(400);
    }
    if version != "HTTP/1.1" {
        return Err(400);
    }
    let mut headers = Vec::new();
    loop {
        let Some(h) = head_line(r, &mut left)? else { return Err(400) };
        if h.is_empty() {
            break;
        }
        if headers.len() >= lim.headers {
            return Err(431);
        }
        // a folded line (obs-fold) is refused, as RFC 9112 allows
        if h[0] == b' ' || h[0] == b'\t' {
            return Err(400);
        }
        let h = String::from_utf8(h).map_err(|_| 400u16)?;
        let (k, v) = h.split_once(':').ok_or(400u16)?;
        if k.is_empty() || !k.bytes().all(token_char) {
            return Err(400);
        }
        let v = v.trim_matches([' ', '\t']);
        if v.bytes().any(|b| (b < b' ' && b != b'\t') || b == 0x7f) {
            return Err(400);
        }
        headers.push((k.to_string(), v.to_string()));
    }
    let req = Request { method: method.to_string(), path: path.to_string(), headers, body: Vec::new() };
    if req.count("host") > 1 || req.count("content-length") > 1 {
        return Err(400);
    }
    Ok(Some(req))
}

/// the body of `req` (Content-Length only): 501 Transfer-Encoding, 411 a POST without a
/// length, 400 a bad length, 413 over `body_max` (before a byte of it is read), an error
/// when it is cut short
pub fn read_body<R: Read>(r: &mut BufReader<R>, req: &mut Request, body_max: usize) -> Result<(), u16> {
    if req.header("transfer-encoding").is_some() {
        return Err(501);
    }
    let len = match req.header("content-length") {
        None if req.method == "POST" => return Err(411),
        None => 0,
        Some(v) => {
            if v.is_empty() || v.len() > 19 || !v.bytes().all(|b| b.is_ascii_digit()) {
                return Err(400);
            }
            v.parse::<u64>().map_err(|_| 400u16)?
        }
    };
    if len > body_max as u64 {
        return Err(413);
    }
    let mut body = Vec::with_capacity(len as usize);
    let n = r.by_ref().take(len).read_to_end(&mut body).map_err(|e| io_code(&e))?;
    if (n as u64) < len {
        return Err(400);
    }
    req.body = body;
    Ok(())
}

/// one whole request: read_head then read_body
pub fn read_request<R: Read>(r: &mut BufReader<R>, lim: &Limits, body_max: usize) -> Result<Option<Request>, u16> {
    let Some(mut req) = read_head(r, lim)? else { return Ok(None) };
    read_body(r, &mut req, body_max)?;
    Ok(Some(req))
}

/// a TcpStream read against an absolute deadline: each read waits at most the time left,
/// past the deadline a read fails with TimedOut (a sender of one byte a second is cut)
pub struct Timed {
    s: TcpStream,
    until: Instant,
}

impl Timed {
    pub fn new(s: TcpStream, d: Duration) -> Timed {
        Timed { s, until: Instant::now() + d }
    }
    /// a new deadline `d` from now (the next request, the body)
    pub fn reset(&mut self, d: Duration) {
        self.until = Instant::now() + d;
    }
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "deadline"));
        }
        self.s.set_read_timeout(Some(left))?;
        self.s.read(buf)
    }
}

/// a's and b's bytes equal; the time taken does not depend on where they differ, nor on
/// the length of either (both are hashed first, the digests compared whole)
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    let (x, y) = (Sha256::digest(a), Sha256::digest(b));
    let mut d = 0u8;
    for (p, q) in x.iter().zip(y.iter()) {
        d |= p ^ q;
    }
    std::hint::black_box(d) == 0
}

/// what every request must pass before it reaches anything else
#[derive(Debug, Clone)]
pub struct Gate {
    /// the address the listener is bound to
    pub bind: IpAddr,
    pub port: u16,
    /// extra Host names accepted (with or without :port)
    pub hosts: Vec<String>,
    /// Origins accepted (exact); any other Origin header is refused
    pub origins: Vec<String>,
    pub token: Secret,
}

/// `host` (a Host header value) as (name, port); an IPv6 literal keeps its brackets off
fn split_host(host: &str) -> Option<(String, Option<u16>)> {
    if let Some(rest) = host.strip_prefix('[') {
        let (ip, after) = rest.split_once(']')?;
        let port = match after {
            "" => None,
            p => Some(p.strip_prefix(':')?.parse().ok()?),
        };
        return Some((format!("[{}]", ip.to_ascii_lowercase()), port));
    }
    match host.rsplit_once(':') {
        Some((n, p)) => {
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some((n.to_ascii_lowercase(), Some(p.parse().ok()?)))
        }
        None => Some((host.to_ascii_lowercase(), None)),
    }
}

fn literal(name: &str) -> Option<IpAddr> {
    name.trim_start_matches('[').trim_end_matches(']').parse().ok()
}

impl Gate {
    fn host_ok(&self, req: &Request) -> bool {
        let Some(h) = req.header("host") else { return false };
        let Some((name, port)) = split_host(h) else { return false };
        // a name the user allowed (a tailnet name in front of `tailscale serve`): with or
        // without a port, the port being this one when given
        if self.hosts.iter().any(|a| a.eq_ignore_ascii_case(&name)) && port.map_or(true, |p| p == self.port) {
            return true;
        }
        if port != Some(self.port) {
            return false;
        }
        if self.bind.is_loopback() {
            // the loopback names; a DNS name other than localhost could be rebound
            return name == "localhost" || literal(&name).is_some_and(|ip| ip.is_loopback());
        }
        match literal(&name) {
            Some(ip) => ip == self.bind || self.bind.is_unspecified(),
            None => false,
        }
    }

    /// Ok = the request may go on. 403 Host not the bound address (DNS rebinding) or an
    /// Origin not allowed (a page in a browser); 401 no / another / a wrong bearer token.
    /// Host and Origin are checked first, so no answer tells a page whether a token was right.
    pub fn check(&self, req: &Request) -> Result<(), u16> {
        if !self.host_ok(req) {
            return Err(403);
        }
        if req.count("origin") > 0 {
            let o = req.header("origin").unwrap_or("");
            if req.count("origin") > 1 || o.is_empty() || !self.origins.iter().any(|a| a == o) {
                return Err(403);
            }
        }
        if self.token.is_empty() || req.count("authorization") != 1 {
            return Err(401);
        }
        let a = req.header("authorization").unwrap_or("");
        let Some((scheme, tok)) = a.split_once(' ') else { return Err(401) };
        if !scheme.eq_ignore_ascii_case("bearer") {
            return Err(401);
        }
        if ct_eq(tok.trim().as_bytes(), self.token.expose().as_bytes()) {
            Ok(())
        } else {
            Err(401)
        }
    }
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        411 => "Length Required",
        413 => "Content Too Large",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

/// one answer: status line, the headers (a name or value with a control character is
/// dropped), Content-Length always, `WWW-Authenticate: Bearer` on 401; never a CORS header
pub fn response(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status} {}\r\n", reason(status));
    for (k, v) in headers {
        let bad = |s: &str| s.bytes().any(|b| b < b' ' || b == 0x7f);
        if bad(k) || bad(v) || k.is_empty() || k.to_ascii_lowercase().starts_with("access-control-") || k.eq_ignore_ascii_case("content-length") {
            continue;
        }
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    if status == 401 {
        out.push_str("WWW-Authenticate: Bearer\r\n");
    }
    out.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    let mut out = out.into_bytes();
    out.extend_from_slice(body);
    out
}

/// native connection questions of one vault: at most `open` up at a time and `per_min`
/// in any 60 s (a flood of initializes can not stack questions, nor fill the app's
/// shared consent queue)
pub struct Budget {
    per_min: usize,
    open: usize,
    now_open: usize,
    taken: std::collections::VecDeque<Instant>,
}

impl Budget {
    pub fn new(per_min: usize, open: usize) -> Budget {
        Budget { per_min, open, now_open: 0, taken: Default::default() }
    }
    /// room for one more question at `now` (taken: release() when it is answered)
    pub fn take(&mut self, now: Instant) -> bool {
        while self.taken.front().is_some_and(|t| now.saturating_duration_since(*t) >= Duration::from_secs(60)) {
            self.taken.pop_front();
        }
        if self.now_open >= self.open || self.taken.len() >= self.per_min {
            return false;
        }
        self.now_open += 1;
        self.taken.push_back(now);
        true
    }
    pub fn release(&mut self) {
        self.now_open = self.now_open.saturating_sub(1);
    }
}

/// connections of one vault: a slot per open connection, given back on drop
#[derive(Clone)]
pub struct Slots {
    left: Arc<Mutex<usize>>,
}

pub struct Slot {
    left: Arc<Mutex<usize>>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        *self.left.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    }
}

impl Slots {
    pub fn new(n: usize) -> Slots {
        Slots { left: Arc::new(Mutex::new(n)) }
    }
    pub fn take(&self) -> Option<Slot> {
        let mut l = self.left.lock().unwrap_or_else(|e| e.into_inner());
        if *l == 0 {
            return None;
        }
        *l -= 1;
        Some(Slot { left: Arc::clone(&self.left) })
    }
}

/// connections of one vault that have not shown the token yet: at most `max`, at most
/// `per_peer` from one peer address, so a few peers cannot hold every slot
#[derive(Clone)]
pub struct PreAuth {
    held: Arc<Mutex<(usize, std::collections::HashMap<IpAddr, usize>)>>,
    max: usize,
    per_peer: usize,
}

/// one connection without the token yet, given back on drop (or once the token is shown)
pub struct PreAuthSlot {
    held: Arc<Mutex<(usize, std::collections::HashMap<IpAddr, usize>)>>,
    peer: IpAddr,
}

impl Drop for PreAuthSlot {
    fn drop(&mut self) {
        let mut h = self.held.lock().unwrap_or_else(|e| e.into_inner());
        h.0 = h.0.saturating_sub(1);
        if let Some(n) = h.1.get_mut(&self.peer) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                h.1.remove(&self.peer);
            }
        }
    }
}

/// the address a peer is counted by: IPv4 as is (also when mapped into IPv6), IPv6 by its /64
pub fn peer_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let s = v6.segments();
                IpAddr::V6(std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
            }
        },
    }
}

impl PreAuth {
    pub fn new(max: usize, per_peer: usize) -> PreAuth {
        PreAuth { held: Arc::new(Mutex::new((0, Default::default()))), max, per_peer }
    }
    pub fn take(&self, peer: IpAddr) -> Option<PreAuthSlot> {
        let peer = peer_key(peer);
        let mut h = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let mine = h.1.get(&peer).copied().unwrap_or(0);
        if h.0 >= self.max || mine >= self.per_peer {
            return None;
        }
        h.0 += 1;
        h.1.insert(peer, mine + 1);
        Some(PreAuthSlot { held: Arc::clone(&self.held), peer })
    }
}

/// a session id: 32 bytes from the OS RNG, lowercase hex (None = the RNG failed: no session)
pub fn session_id() -> Option<String> {
    let mut b = [0u8; 32];
    crate::vaultfs::os_random(&mut b).ok()?;
    Some(b.iter().map(|x| format!("{x:02x}")).collect())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::cfg::Secret;
    use std::io::{BufReader, Write};
    use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
    use std::time::{Duration, Instant};

    const TOK: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn parse(raw: &[u8], body_max: usize) -> Result<Option<Request>, u16> {
        read_request(&mut BufReader::new(raw), &LIMITS, body_max)
    }

    /// the head only: the gate runs before a body is read (a POST without a length is
    /// read_body's 411, not the gate's business)
    fn req(head: &str) -> Request {
        read_head(&mut BufReader::new(format!("{head}\r\n\r\n").as_bytes()), &LIMITS).unwrap().unwrap()
    }

    fn gate() -> Gate {
        Gate { bind: IpAddr::V4(Ipv4Addr::LOCALHOST), port: 47210, hosts: vec![], origins: vec![], token: Secret::new(TOK.into()) }
    }

    #[test]
    fn http_reads_a_request_with_a_body() {
        let r = parse(b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:47210\r\nContent-Length: 4\r\ncontent-type: application/json\r\n\r\n{}\r\nXX", LIMITS.body)
            .unwrap()
            .unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str()), ("POST", "/mcp"));
        assert_eq!(r.header("content-length"), Some("4"));
        assert_eq!(r.header("Content-Type"), Some("application/json"), "names are case-insensitive");
        assert_eq!(r.body, b"{}\r\n");
        // a clean EOF before any byte is no request, not an error
        assert_eq!(parse(b"", LIMITS.body), Ok(None));
    }

    #[test]
    fn http_bounds_the_head_and_the_body() {
        // too many header bytes, too many headers: 431
        let big = format!("GET /mcp HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(LIMITS.header_bytes));
        assert_eq!(parse(big.as_bytes(), LIMITS.body).err(), Some(431));
        let many: String = (0..=LIMITS.headers).map(|i| format!("X{i}: y\r\n")).collect();
        assert_eq!(parse(format!("GET /mcp HTTP/1.1\r\n{many}\r\n").as_bytes(), LIMITS.body).err(), Some(431));
        // a body over the limit is refused before it is read: 413
        let over = format!("POST /mcp HTTP/1.1\r\nContent-Length: {}\r\n\r\n", LIMITS.body_init + 1);
        assert_eq!(parse(over.as_bytes(), LIMITS.body_init).err(), Some(413));
        // chunked bodies are not taken: 501; a POST without a length: 411
        assert_eq!(parse(b"POST /mcp HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n", LIMITS.body).err(), Some(501));
        assert_eq!(parse(b"POST /mcp HTTP/1.1\r\n\r\n", LIMITS.body).err(), Some(411));
        // malformed: bad request line, two lengths, a bad length, two Host headers, a line fold, HTTP/1.0
        for bad in [
            &b"POST\r\n\r\n"[..],
            b"POST /mcp HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
            b"POST /mcp HTTP/1.1\r\nContent-Length: -1\r\n\r\n",
            b"POST /mcp HTTP/1.1\r\nContent-Length: +1\r\n\r\nx",
            b"GET /mcp HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n",
            b"GET /mcp HTTP/1.1\r\nX: a\r\n b\r\n\r\n",
            b"GET /mcp HTTP/1.0\r\n\r\n",
        ] {
            assert_eq!(parse(bad, LIMITS.body).err(), Some(400), "{}", String::from_utf8_lossy(bad));
        }
        // a body cut short is an error, not a short request
        assert!(parse(b"POST /mcp HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc", LIMITS.body).is_err());
    }

    #[test]
    fn http_cuts_a_slow_head_at_its_deadline() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (s, _) = l.accept().unwrap();
        let t = std::thread::spawn(move || {
            // one byte every 50 ms: each read is quick, the head never ends
            for b in b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Slow: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".iter() {
                if c.write_all(&[*b]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let t0 = Instant::now();
        let r = read_request(&mut BufReader::new(Timed::new(s, Duration::from_millis(400))), &LIMITS, LIMITS.body);
        assert_eq!(r.err(), Some(408));
        assert!(t0.elapsed() < Duration::from_secs(2), "cut at the deadline, not after the last byte ({:?})", t0.elapsed());
        let _ = t.join();
        assert!(LIMITS.head_time <= Duration::from_secs(10) && LIMITS.body_time <= Duration::from_secs(30));
        assert!(LIMITS.idle_time <= Duration::from_secs(120));
    }

    #[test]
    fn http_gate_wants_the_bound_host() {
        let g = gate();
        let auth = format!("Authorization: Bearer {TOK}");
        for ok in ["127.0.0.1:47210", "localhost:47210"] {
            assert_eq!(g.check(&req(&format!("POST /mcp HTTP/1.1\r\nHost: {ok}\r\n{auth}"))), Ok(()), "{ok}");
        }
        // DNS rebinding: a name the user did not allow, another port, no Host at all
        for bad in ["Host: evil.example:47210", "Host: 127.0.0.1:47211", "Host: 127.0.0.1", "Host: 127.0.0.1:47210.evil", ""] {
            let r = req(&format!("POST /mcp HTTP/1.1\r\n{bad}{}{auth}", if bad.is_empty() { "" } else { "\r\n" }));
            assert_eq!(g.check(&r), Err(403), "{bad:?}");
        }
        // a name the user allowed (e.g. a tailnet name in front of tailscale serve)
        let g2 = Gate { hosts: vec!["box.tail1234.ts.net".into()], ..gate() };
        assert_eq!(g2.check(&req(&format!("POST /mcp HTTP/1.1\r\nHost: box.tail1234.ts.net\r\n{auth}"))), Ok(()));
        assert_eq!(g2.check(&req(&format!("POST /mcp HTTP/1.1\r\nHost: BOX.tail1234.ts.net:47210\r\n{auth}"))), Ok(()));
        // the IPv6 loopback when bound there
        let g6 = Gate { bind: "::1".parse().unwrap(), ..gate() };
        assert_eq!(g6.check(&req(&format!("POST /mcp HTTP/1.1\r\nHost: [::1]:47210\r\n{auth}"))), Ok(()));
        // a network bind: its own address, not the loopback names
        let gn = Gate { bind: "100.64.1.2".parse().unwrap(), ..gate() };
        assert_eq!(gn.check(&req(&format!("POST /mcp HTTP/1.1\r\nHost: 100.64.1.2:47210\r\n{auth}"))), Ok(()));
        assert_eq!(gn.check(&req(&format!("POST /mcp HTTP/1.1\r\nHost: localhost:47210\r\n{auth}"))), Err(403));
    }

    #[test]
    fn http_gate_refuses_an_origin_unless_allowed() {
        let g = gate();
        let base = format!("POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:47210\r\nAuthorization: Bearer {TOK}");
        for o in ["https://evil.example", "null", "http://127.0.0.1:47210", ""] {
            assert_eq!(g.check(&req(&format!("{base}\r\nOrigin: {o}"))), Err(403), "Origin {o:?}");
        }
        let g2 = Gate { origins: vec!["https://harness.example".into()], ..gate() };
        assert_eq!(g2.check(&req(&format!("{base}\r\nOrigin: https://harness.example"))), Ok(()));
        assert_eq!(g2.check(&req(&format!("{base}\r\nOrigin: https://harness.example.evil"))), Err(403));
    }

    #[test]
    fn http_gate_wants_the_token_on_every_request() {
        let g = gate();
        let h = "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:47210";
        assert_eq!(g.check(&req(h)), Err(401), "no token");
        assert_eq!(g.check(&req(&format!("{h}\r\nAuthorization: Bearer {}", "f".repeat(64)))), Err(401), "wrong token");
        assert_eq!(g.check(&req(&format!("{h}\r\nAuthorization: Bearer {}", &TOK[..63]))), Err(401), "a prefix");
        assert_eq!(g.check(&req(&format!("{h}\r\nAuthorization: Bearer {TOK}0"))), Err(401), "longer");
        assert_eq!(g.check(&req(&format!("{h}\r\nAuthorization: Basic {TOK}"))), Err(401), "another scheme");
        assert_eq!(g.check(&req(&format!("{h}\r\nAuthorization: bearer {TOK}"))), Ok(()), "the scheme is case-insensitive");
        // a token in the URL is not a token
        let q = req(&format!("POST /mcp?token={TOK} HTTP/1.1\r\nHost: 127.0.0.1:47210"));
        assert_eq!(g.check(&q), Err(401));
        // an empty stored token opens nothing
        let none = Gate { token: Secret::default(), ..gate() };
        assert_eq!(none.check(&req(&format!("{h}\r\nAuthorization: Bearer "))), Err(401));
        assert_eq!(none.check(&req(h)), Err(401));
        // the Host and Origin checks come first: no answer tells a page whether a token was right
        assert_eq!(g.check(&req(&format!("{h}\r\nOrigin: https://evil.example"))), Err(403));
    }

    #[test]
    fn http_ct_eq_compares_whole_values() {
        assert!(ct_eq(TOK.as_bytes(), TOK.as_bytes()));
        assert!(!ct_eq(TOK.as_bytes(), &TOK.as_bytes()[..63]));
        assert!(!ct_eq(b"", TOK.as_bytes()));
        assert!(ct_eq(b"", b""));
        let mut last = TOK.as_bytes().to_vec();
        last[63] ^= 1;
        assert!(!ct_eq(TOK.as_bytes(), &last));
        let mut first = TOK.as_bytes().to_vec();
        first[0] ^= 1;
        assert!(!ct_eq(TOK.as_bytes(), &first));
    }

    #[test]
    fn http_answers_carry_no_cors_and_say_how_to_authenticate() {
        let r = String::from_utf8(response(401, &[], b"")).unwrap();
        assert!(r.starts_with("HTTP/1.1 401 "), "{r}");
        assert!(r.contains("\r\nWWW-Authenticate: Bearer"), "{r}");
        let ok = String::from_utf8(response(200, &[("Content-Type", "application/json"), ("Mcp-Session-Id", "s")], b"{}")).unwrap();
        assert!(ok.contains("\r\nContent-Length: 2\r\n") && ok.ends_with("\r\n\r\n{}"), "{ok}");
        for r in [&r, &ok] {
            assert!(!r.to_ascii_lowercase().contains("access-control-"), "{r}");
        }
        // a header value can not split the answer
        let inj = String::from_utf8(response(200, &[("Mcp-Session-Id", "a\r\nSet-Cookie: x")], b"")).unwrap();
        assert!(!inj.contains("\r\nSet-Cookie"), "{inj}");
    }

    #[test]
    fn http_consent_budget_is_one_open_and_a_few_a_minute() {
        let t0 = Instant::now();
        let mut b = Budget::new(LIMITS.consent_per_min, 1);
        assert!(b.take(t0));
        assert!(!b.take(t0), "one question open at a time");
        b.release();
        for i in 1..LIMITS.consent_per_min {
            assert!(b.take(t0 + Duration::from_secs(i as u64)), "{i}");
            b.release();
        }
        assert!(!b.take(t0 + Duration::from_secs(30)), "the minute's budget is spent");
        assert!(b.take(t0 + Duration::from_secs(61)), "a minute later there is room again");
        assert!(LIMITS.consent_per_min <= 10);
    }

    #[test]
    fn http_connection_slots_are_bounded_and_given_back() {
        let s = Slots::new(2);
        let a = s.take().unwrap();
        let _b = s.take().unwrap();
        assert!(s.take().is_none(), "the third connection gets no slot");
        drop(a);
        assert!(s.take().is_some(), "a closed connection frees its slot");
        assert!(LIMITS.conns >= 2 && LIMITS.conns <= 64);
    }

    #[test]
    fn http_connections_without_the_token_are_few_per_peer_and_fewer_than_all() {
        // the defaults: a peer cannot take all unauthenticated places, and those leave room
        assert!(LIMITS.preauth_per_peer < LIMITS.preauth && LIMITS.preauth < LIMITS.conns);
        assert!(LIMITS.preauth_time < LIMITS.head_time && LIMITS.preauth_time <= Duration::from_secs(5));
        let p = PreAuth::new(5, 2);
        let one = IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1));
        let two = IpAddr::V4(Ipv4Addr::new(100, 64, 0, 2));
        let a = p.take(one).unwrap();
        let _b = p.take(one).unwrap();
        assert!(p.take(one).is_none(), "a third connection of one peer waits for nothing: refused");
        // the same peer as an IPv4-mapped IPv6 address counts as the same peer
        assert!(p.take("::ffff:100.64.0.1".parse().unwrap()).is_none());
        let _c = p.take(two).unwrap();
        // IPv6 peers count by /64: other host bits are the same peer
        let _d = p.take("fd7a:115c:a1e0:1::1".parse().unwrap()).unwrap();
        let _e = p.take("fd7a:115c:a1e0:1::2".parse().unwrap()).unwrap();
        assert!(p.take("fd7a:115c:a1e0:1::3".parse().unwrap()).is_none(), "same /64");
        // the whole cap: a new peer is refused too once all places are held
        assert!(p.take(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 3))).is_none(), "five held");
        drop(a);
        assert!(p.take(one).is_some(), "a connection that shows the token or ends frees its place");
    }

    #[test]
    fn http_session_ids_come_from_the_os_rng() {
        let (a, b) = (session_id().unwrap(), session_id().unwrap());
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()), "{a}");
        assert_ne!(a, b);
    }
}
