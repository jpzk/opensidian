// SPDX-License-Identifier: GPL-3.0-or-later
/* http_win — the plugin store's HTTPS client on Windows (plugin_store::http_get).

   Linux uses libsoup, the library webkit already links. The Windows equivalent
   of "what the platform already ships" is WinHTTP: TLS is Schannel, the trust
   store is the system's, the proxy is WinHTTP's static one (never WPAD). No
   TLS stack and no CA bundle enter the binary.

   The rules are plugin_store's, not this file's, and they are the same ones:
     - every URL goes through plugin_store::check_url BEFORE it is requested
       (https only, exact host allowlist, no credentials, default port);
     - WinHTTP never follows a redirect by itself (WINHTTP_DISABLE_REDIRECTS):
       a 3xx comes back to us, its Location goes through next_hop -> check_url,
       at most MAX_REDIRECTS times;
     - no cookies, no automatic authentication: nothing of the user's rides
       along on a request to GitHub;
     - a per-I/O timeout, a whole-request deadline, and a byte cap that is
       enforced on the declared length and again on the bytes actually read.
   This file only speaks HTTP. A handle is closed by `H`'s Drop, in every path. */

use crate::plugin_store::{check_url, mirror_base, next_hop, wire_url, DEADLINE, IO_TIMEOUT_S, MAX_REDIRECTS};
use std::ffi::c_void;
use std::time::Instant;
use windows_sys::Win32::Networking::WinHttp::*;

/// an HINTERNET, closed on drop
struct H(*mut c_void);
impl Drop for H {
    fn drop(&mut self) {
        // SAFETY: a handle WinHTTP gave us, closed exactly once
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last(what: &str, step: &str, host: &str) -> String {
    format!("{what}: {host} — {step}: {}", std::io::Error::last_os_error())
}

/// a handle or the error of the call that should have produced it
fn handle(h: *mut c_void, what: &str, step: &str, host: &str) -> Result<H, String> {
    if h.is_null() { Err(last(what, step, host)) } else { Ok(H(h)) }
}

/// a numeric response header (status, content length), None when absent
fn header_u32(req: &H, which: u32) -> Option<u32> {
    let (mut v, mut len) = (0u32, 4u32);
    // SAFETY: a 4-byte buffer for a header asked as a number
    let ok = unsafe { WinHttpQueryHeaders(req.0, which | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(), &mut v as *mut u32 as *mut c_void, &mut len, std::ptr::null_mut()) };
    (ok != 0).then_some(v)
}

/// Content-Length as a 64-bit number (07-F5), None when absent: "absent" is not 0 (07-F2)
fn header_u64(req: &H, which: u32) -> Option<u64> {
    let (mut v, mut len) = (0u64, 8u32);
    // SAFETY: an 8-byte buffer for a header asked as a 64-bit number
    let ok = unsafe { WinHttpQueryHeaders(req.0, which | QUERY_FLAG_NUMBER64, std::ptr::null(), &mut v as *mut u64 as *mut c_void, &mut len, std::ptr::null_mut()) };
    (ok != 0).then_some(v)
}

fn location(req: &H) -> Option<String> {
    let mut buf = vec![0u16; 4096];
    let mut len = (buf.len() * 2) as u32; // in BYTES, in and out
    // SAFETY: the buffer is `len` bytes long
    let ok = unsafe { WinHttpQueryHeaders(req.0, WINHTTP_QUERY_LOCATION, std::ptr::null(), buf.as_mut_ptr() as *mut c_void, &mut len, std::ptr::null_mut()) };
    (ok != 0).then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).min(buf.len())]))
}

/* winhttp.h values, spelled here so the build does not hang on which of them a given
   windows-sys release exports under which name (public WinHTTP docs: WinHttpOpen,
   Option Flags, Query Info Flags, WinHttpOpenRequest) */
/// WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: the static WinHTTP proxy (netsh winhttp / registry)
/// or none. Never WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY (4), which runs WPAD: a LAN
/// attacker answering DHCP 252 / wpad.<suffix> would become our proxy (07-F1).
const ACCESS_DEFAULT_PROXY: u32 = 0;
#[cfg(test)]
const ACCESS_AUTOMATIC_PROXY: u32 = 4;
const OPT_RECEIVE_TIMEOUT: u32 = 6;
const OPT_RECEIVE_RESPONSE_TIMEOUT: u32 = 7;
const OPT_AUTOLOGON_POLICY: u32 = 77;
const OPT_SERVER_CERT_CONTEXT: u32 = 78;
const OPT_SECURE_PROTOCOLS: u32 = 84;
const AUTOLOGON_SECURITY_LEVEL_HIGH: u32 = 2;
const PROTO_TLS1_2: u32 = 0x0000_0800;
const PROTO_TLS1_3: u32 = 0x0000_2000;
const QUERY_FLAG_NUMBER64: u32 = 0x0800_0000;
/// WINHTTP_FLAG_ESCAPE_DISABLE: the url crate already percent-encoded the path (07-F7)
const FLAG_ESCAPE_DISABLE: u32 = 0x0000_0040;

#[link(name = "crypt32")]
extern "system" {
    fn CertFreeCertificateContext(ctx: *const c_void) -> i32;
}

fn set_u32(h: &H, opt: u32, v: u32) -> bool {
    // SAFETY: a DWORD option, 4 bytes
    unsafe { WinHttpSetOption(h.0, opt, &v as *const u32 as *const c_void, 4) != 0 }
}

/// the session: no WPAD, TLS 1.2 or later only, never the user's logon on any server
fn session(what: &str) -> Result<H, String> {
    let agent = wide(concat!("opensidian/", env!("CARGO_PKG_VERSION"), " plugin-browser"));
    // SAFETY: a NUL-terminated UTF-16 agent that outlives the call
    let sess = handle(unsafe { WinHttpOpen(agent.as_ptr(), ACCESS_DEFAULT_PROXY, std::ptr::null(), std::ptr::null(), 0) }, what, "open", "winhttp")?;
    let ms = (IO_TIMEOUT_S * 1000) as i32;
    // SAFETY: a live session handle
    if unsafe { WinHttpSetTimeouts(sess.0, ms, ms, ms, ms) } == 0 {
        return Err(last(what, "timeouts", "winhttp"));
    }
    // 07-F4: TLS floor 1.2. Builds without TLS 1.3 in WinHTTP refuse the 1.3 bit: 1.2 alone
    // then; if even that is refused the request is not made at all.
    if !set_u32(&sess, OPT_SECURE_PROTOCOLS, PROTO_TLS1_2 | PROTO_TLS1_3) && !set_u32(&sess, OPT_SECURE_PROTOCOLS, PROTO_TLS1_2) {
        return Err(last(what, "TLS 1.2 floor", "winhttp"));
    }
    Ok(sess)
}

/// 07-F1: a response on a secure request is trusted only if a TLS session with the
/// server produced it. A proxy's own plaintext answer to CONNECT (a forged 302 or 200)
/// comes with no server certificate.
fn trusted(secure: bool, has_cert: bool) -> bool {
    !secure || has_cert
}

fn server_cert(req: &H) -> bool {
    let mut ctx: *const c_void = std::ptr::null();
    let mut len = std::mem::size_of::<*const c_void>() as u32;
    // SAFETY: a pointer-sized buffer; on success WinHTTP hands us a CERT_CONTEXT reference
    // we own and free exactly once
    let ok = unsafe { WinHttpQueryOption(req.0, OPT_SERVER_CERT_CONTEXT, &mut ctx as *mut *const c_void as *mut c_void, &mut len) } != 0;
    if ok && !ctx.is_null() {
        unsafe { CertFreeCertificateContext(ctx) };
        return true;
    }
    false
}

/// a body is whole only if it is exactly as long as the server declared (07-F2)
fn whole(declared: Option<u64>, got: usize) -> bool {
    declared.map_or(true, |d| d == got as u64)
}

/// what is left of the whole-request deadline, in ms for WinHTTP, or None once it passed
fn left_ms(deadline: Instant) -> Option<u32> {
    let left = deadline.checked_duration_since(Instant::now())?;
    (!left.is_zero()).then(|| left.as_millis().clamp(1, u32::MAX as u128 / 2) as u32)
}

pub fn get(logical: &str, cap: u64, what: &str) -> Result<Vec<u8>, String> {
    get_by(logical, cap, what, Instant::now() + DEADLINE)
}

fn get_by(logical: &str, cap: u64, what: &str, deadline: Instant) -> Result<Vec<u8>, String> {
    let base = mirror_base();
    let mut cur = check_url(logical)?;
    // SAFETY (every call below): NUL-terminated UTF-16 strings that outlive the
    // call, handles checked for null before use, buffers of the stated length
    let sess = session(what)?;
    for _ in 0..=MAX_REDIRECTS {
        // 07-F3: the deadline holds across hops, not only inside one body
        let left = left_ms(deadline).ok_or_else(|| format!("{what}: timed out"))?;
        // what is really requested: the logical URL, or its path under the
        // loopback fixture mirror (tests), which may be plain http
        let wire = url::Url::parse(&wire_url(&cur, base.as_ref())).map_err(|_| format!("{what}: bad request URL {cur}"))?;
        let host = cur.host_str().unwrap_or("?").to_string();
        let secure = wire.scheme() == "https";
        let whost = wide(wire.host_str().ok_or_else(|| format!("{what}: bad request URL {cur}"))?);
        let port = wire.port_or_known_default().unwrap_or(443);
        let conn = handle(unsafe { WinHttpConnect(sess.0, whost.as_ptr(), port, 0) }, what, "connect", &host)?;
        let mut object = wire.path().to_string();
        if let Some(q) = wire.query() {
            object.push('?');
            object.push_str(q);
        }
        let (verb, object) = (wide("GET"), wide(&object));
        let flags = FLAG_ESCAPE_DISABLE | if secure { WINHTTP_FLAG_SECURE } else { 0 };
        let req = handle(
            unsafe { WinHttpOpenRequest(conn.0, verb.as_ptr(), object.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), flags) },
            what,
            "request",
            &host,
        )?;
        let off: u32 = WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        if !set_u32(&req, WINHTTP_OPTION_DISABLE_FEATURE, off) {
            // never go on with a client that would follow redirects by itself
            return Err(last(what, "disable redirects", &host));
        }
        // 07-F4: never hand the user's logon (NTLM/Negotiate) to any server or proxy
        if !set_u32(&req, OPT_AUTOLOGON_POLICY, AUTOLOGON_SECURITY_LEVEL_HIGH) {
            return Err(last(what, "autologon policy", &host));
        }
        // 07-F3: header receipt (whole, and per packet) gets no more than what is left
        let io = left.min(IO_TIMEOUT_S * 1000);
        if !set_u32(&req, OPT_RECEIVE_RESPONSE_TIMEOUT, left) || !set_u32(&req, OPT_RECEIVE_TIMEOUT, io) {
            return Err(last(what, "timeouts", &host));
        }
        if cur.host_str() == Some("api.github.com") {
            let h = wide("Accept: application/vnd.github+json");
            if unsafe { WinHttpAddRequestHeaders(req.0, h.as_ptr(), u32::MAX, WINHTTP_ADDREQ_FLAG_ADD) } == 0 {
                return Err(last(what, "header", &host));
            }
        }
        if unsafe { WinHttpSendRequest(req.0, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) } == 0 {
            return Err(last(what, "send", &host));
        }
        if unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) } == 0 {
            return Err(last(what, "response", &host));
        }
        // 07-F1: nothing below (status, Location, body) is believed unless it came over
        // TLS from the server; a proxy's CONNECT reply has no server certificate
        if !trusted(secure, secure && server_cert(&req)) {
            return Err(format!("{what}: {host} — the answer did not come over TLS from the server (a proxy's reply?)"));
        }
        let code = header_u32(&req, WINHTTP_QUERY_STATUS_CODE).ok_or_else(|| last(what, "status", &host))?;
        if (300..400).contains(&code) && code != 304 {
            let loc = location(&req).ok_or_else(|| format!("{what}: HTTP {code} without a Location"))?;
            cur = next_hop(&cur, &loc, base.as_ref()).map_err(|e| format!("{what}: redirect {e}"))?;
            continue;
        }
        if code != 200 {
            let hint = if (code == 403 || code == 429) && cur.host_str() == Some("api.github.com") {
                " (GitHub's anonymous API rate limit; try again later)"
            } else {
                ""
            };
            return Err(format!("{what}: HTTP {code} from {host}{hint}"));
        }
        let declared = header_u64(&req, WINHTTP_QUERY_CONTENT_LENGTH);
        if let Some(d) = declared.filter(|d| *d > cap) {
            return Err(format!("refused: {what} is {d} bytes, over the {cap}-byte cap"));
        }
        let mut out = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if Instant::now() > deadline {
                return Err(format!("{what}: timed out"));
            }
            let mut n = 0u32;
            if unsafe { WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut n) } == 0 {
                return Err(last(what, "read", &host));
            }
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..(n as usize).min(buf.len())]);
            if out.len() as u64 > cap {
                return Err(format!("refused: {what} is larger than the {cap}-byte cap"));
            }
        }
        if !whole(declared, out.len()) {
            return Err(format!("{what}: got {} of {} bytes from {host}", out.len(), declared.unwrap_or(0)));
        }
        return Ok(out);
    }
    Err(format!("{what}: more than {MAX_REDIRECTS} redirects"))
}

/// WINHTTP_QUERY_RETRY_AFTER (winhttp.h)
const QUERY_RETRY_AFTER: u32 = 36;

/// agent-core (agentchat/net.rs): one streamed request to an Agent endpoint. NOT the store's
/// rules: the URL was checked by agentchat::net::check (https, or http to loopback), there is no
/// host allowlist. The same hardening otherwise: no redirect followed (a 3xx is an error — the
/// Authorization header must never follow one), no cookies, no automatic authentication, no
/// WPAD, TLS 1.2+, the answer believed only over TLS from the server. The key is added as a
/// request header here and never appears in an error. Cancel is checked between reads.
pub fn agent_send(url: &url::Url, req: &crate::agentchat::net::Req, cancel: &crate::agentchat::net::Cancel, sink: crate::agentchat::net::Sink) -> Result<(), crate::agentchat::net::NetErr> {
    use crate::agentchat::net::{err_body, redact, NetErr, ERR_BODY_MAX, IO_TIMEOUT_S as AIO, RESP_MAX, STREAM_DEADLINE};
    let what = "Agent";
    // the choke point, again HERE (the guard in main.rs pins it before the session): offline mode
    // and lockdown refuse before any session or socket exists, whoever calls this
    crate::net_allowed(what).map_err(NetErr::Refused)?;
    crate::agentchat::net::check(url.as_str()).map_err(NetErr::Refused)?;
    let red = |e: String| NetErr::Other(redact(&e, req.key));
    let deadline = Instant::now() + STREAM_DEADLINE;
    let host = url.host_str().unwrap_or("?").to_string();
    let secure = url.scheme() == "https";
    // SAFETY (every call below): NUL-terminated UTF-16 strings that outlive the call, handles
    // checked for null before use, buffers of the stated length
    let sess = session(what).map_err(red)?;
    let ms = (AIO * 1000) as i32;
    if unsafe { WinHttpSetTimeouts(sess.0, ms, ms, ms, ms) } == 0 {
        return Err(red(last(what, "timeouts", "winhttp")));
    }
    let whost = wide(url.host_str().ok_or_else(|| NetErr::Other(format!("{what}: bad request URL")))?);
    let port = url.port_or_known_default().unwrap_or(443);
    let conn = handle(unsafe { WinHttpConnect(sess.0, whost.as_ptr(), port, 0) }, what, "connect", &host).map_err(red)?;
    let mut object = url.path().to_string();
    if let Some(q) = url.query() {
        object.push('?');
        object.push_str(q);
    }
    let (verb, object) = (wide(if req.body.is_some() { "POST" } else { "GET" }), wide(&object));
    let flags = FLAG_ESCAPE_DISABLE | if secure { WINHTTP_FLAG_SECURE } else { 0 };
    let rq = handle(
        unsafe { WinHttpOpenRequest(conn.0, verb.as_ptr(), object.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), flags) },
        what,
        "request",
        &host,
    )
    .map_err(red)?;
    let off: u32 = WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
    if !set_u32(&rq, WINHTTP_OPTION_DISABLE_FEATURE, off) {
        return Err(red(last(what, "disable redirects", &host)));
    }
    if !set_u32(&rq, OPT_AUTOLOGON_POLICY, AUTOLOGON_SECURITY_LEVEL_HIGH) {
        return Err(red(last(what, "autologon policy", &host)));
    }
    let mut hdrs = String::from("Accept: text/event-stream, application/json\r\n");
    if req.body.is_some() {
        hdrs.push_str("Content-Type: application/json\r\n");
    }
    if let Some(k) = req.key {
        hdrs.push_str("Authorization: Bearer ");
        hdrs.push_str(k.expose());
        hdrs.push_str("\r\n");
    }
    let wh = wide(&hdrs);
    let added = unsafe { WinHttpAddRequestHeaders(rq.0, wh.as_ptr(), u32::MAX, WINHTTP_ADDREQ_FLAG_ADD) } != 0;
    drop(wh);
    drop(hdrs);
    if !added {
        return Err(NetErr::Other(format!("{what}: {host} — could not set the request headers")));
    }
    let body: &[u8] = req.body.as_deref().unwrap_or(&[]);
    let blen = body.len() as u32;
    let bptr = if body.is_empty() { std::ptr::null() } else { body.as_ptr() as *const c_void };
    if cancel.is() {
        return Err(NetErr::Cancelled);
    }
    if unsafe { WinHttpSendRequest(rq.0, std::ptr::null(), 0, bptr, blen, blen, 0) } == 0 {
        return Err(red(last(what, "send", &host)));
    }
    if unsafe { WinHttpReceiveResponse(rq.0, std::ptr::null_mut()) } == 0 {
        return Err(if cancel.is() { NetErr::Cancelled } else { red(last(what, "response", &host)) });
    }
    if !trusted(secure, secure && server_cert(&rq)) {
        return Err(NetErr::Other(format!("{what}: {host} — the answer did not come over TLS from the server (a proxy's reply?)")));
    }
    let code = header_u32(&rq, WINHTTP_QUERY_STATUS_CODE).ok_or_else(|| red(last(what, "status", &host)))?;
    if (300..400).contains(&code) {
        return Err(NetErr::Refused(format!("{what}: {host} answered with a redirect (HTTP {code}); not followed — set the final URL as the base")));
    }
    let ok = (200..300).contains(&code);
    let retry_after = header_u32(&rq, QUERY_RETRY_AFTER).map(u64::from);
    let mut buf = vec![0u8; 64 * 1024];
    let mut got: u64 = 0;
    let mut err = Vec::new();
    loop {
        if cancel.is() {
            return Err(NetErr::Cancelled);
        }
        if Instant::now() > deadline {
            return Err(NetErr::Other(format!("{what}: {host}: the response took over {} min", STREAM_DEADLINE.as_secs() / 60)));
        }
        let mut n = 0u32;
        if unsafe { WinHttpReadData(rq.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut n) } == 0 {
            return Err(if cancel.is() { NetErr::Cancelled } else { red(last(what, "read", &host)) });
        }
        if n == 0 {
            break;
        }
        let n = (n as usize).min(buf.len());
        got += n as u64;
        if ok {
            if got > RESP_MAX {
                return Err(NetErr::Other(format!("{what}: {host}: the response is over {} MiB", RESP_MAX >> 20)));
            }
            sink(&buf[..n]).map_err(red)?;
        } else {
            err.extend_from_slice(&buf[..n]);
            if err.len() >= ERR_BODY_MAX {
                break;
            }
        }
    }
    if ok {
        Ok(())
    } else {
        Err(NetErr::Status { code, retry_after, body: err_body(&err, req.key) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// a one-thread HTTP/1.1 fixture on a loopback port: `route(path)` answers
    /// (status, extra headers, body); it serves `n` requests and stops
    fn serve(n: usize, route: impl Fn(&str) -> (u16, String, Vec<u8>) + Send + 'static) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let t = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..n {
                let (mut s, _) = l.accept().unwrap();
                let mut req = Vec::new();
                let mut b = [0u8; 1024];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(k) => req.extend_from_slice(&b[..k]),
                    }
                }
                let text = String::from_utf8_lossy(&req).to_string();
                let path = text.split_whitespace().nth(1).unwrap_or("").to_string();
                let (code, headers, body) = route(&path);
                // a route that names its own Content-Length lies about the body on purpose
                let cl = if headers.contains("Content-Length:") { String::new() } else { format!("Content-Length: {}\r\n", body.len()) };
                let head = format!("HTTP/1.1 {code} X\r\n{cl}Connection: close\r\n{headers}\r\n");
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body));
                seen.push(text);
            }
            seen
        });
        (base, t)
    }

    /// The mirror env is process-global and cargo runs tests as threads of one
    /// process, so every case that needs it lives in this ONE test.
    #[test]
    fn http_win_fetches_follows_checked_redirects_and_enforces_the_rules() {
        let (base, t) = serve(7, |path| match path {
            "/raw.githubusercontent.com/o/r/main/ok.txt" => (200, String::new(), b"hello".to_vec()),
            // a redirect to an allowlisted host: followed, by us
            "/raw.githubusercontent.com/o/r/main/moved" => (302, "Location: https://raw.githubusercontent.com/o/r/main/ok.txt\r\n".into(), vec![]),
            // a redirect off the allowlist: never requested
            "/raw.githubusercontent.com/o/r/main/evil" => (302, "Location: https://evil.example/x\r\n".into(), vec![]),
            "/raw.githubusercontent.com/o/r/main/big" => (200, String::new(), vec![b'x'; 5000]),
            "/api.github.com/repos/o/r" => (403, String::new(), vec![]),
            // 07-F2: 10 bytes where 100 were declared, then the connection closes
            "/raw.githubusercontent.com/o/r/main/short" => (200, "Content-Length: 100\r\n".into(), vec![b'y'; 10]),
            _ => (404, String::new(), vec![]),
        });
        std::env::set_var(crate::plugin_store::BASE_ENV, &base);
        let u = |p: &str| format!("https://raw.githubusercontent.com/o/r/main/{p}");
        let ok = get(&u("ok.txt"), 1 << 20, "t");
        let moved = get(&u("moved"), 1 << 20, "t"); // 2 requests
        let evil = get(&u("evil"), 1 << 20, "t");
        let big = get(&u("big"), 1000, "t");
        let api = get("https://api.github.com/repos/o/r", 1 << 20, "t");
        let short = get(&u("short"), 1 << 20, "t");
        std::env::remove_var(crate::plugin_store::BASE_ENV);
        let seen = t.join().unwrap();
        assert_eq!(ok.as_deref(), Ok(&b"hello"[..]));
        assert_eq!(moved.as_deref(), Ok(&b"hello"[..]), "a redirect to an allowed host is followed");
        let e = evil.unwrap_err();
        assert!(e.contains("redirect") && e.contains("not on the plugin store allowlist"), "{e}");
        assert!(big.unwrap_err().contains("over the 1000-byte cap"));
        let e = api.unwrap_err();
        assert!(e.contains("HTTP 403") && e.contains("rate limit"), "{e}");
        assert!(short.is_err(), "a truncated body is never returned as a whole one: {short:?}");
        assert_eq!(seen.len(), 7, "exactly the requests we made: WinHTTP followed nothing by itself");
        assert!(seen.iter().all(|r| r.contains("plugin-browser")), "user agent");
        assert!(seen.iter().all(|r| !r.to_ascii_lowercase().contains("cookie:") && !r.to_ascii_lowercase().contains("authorization:")));
        assert!(seen[5].contains("Accept: application/vnd.github+json"), "{}", seen[5]);
        // and the egress check runs before any socket: nothing was listening for these
        assert!(get("http://raw.githubusercontent.com/x", 10, "t").unwrap_err().contains("not https"));
        assert!(get("https://example.org/x", 10, "t").unwrap_err().contains("allowlist"));
    }

    #[test]
    fn http_win_trusts_only_tls_answers_whole_bodies_and_the_deadline() {
        // 07-F1: a secure request's answer without a server certificate (a proxy's own
        // reply to CONNECT) is refused; the plain-http loopback mirror needs none
        assert!(!trusted(true, false));
        assert!(trusted(true, true));
        assert!(trusted(false, false));
        // 07-F2: exactly the declared length, or no declared length at all
        assert!(whole(Some(5), 5));
        assert!(!whole(Some(100), 10));
        assert!(!whole(Some(0), 1));
        assert!(whole(None, 7));
        // 07-F3: a passed deadline stops the next hop before any socket opens
        assert_eq!(left_ms(Instant::now() - std::time::Duration::from_millis(5)), None);
        assert!(left_ms(Instant::now() + std::time::Duration::from_secs(60)).unwrap() > 50_000);
        let e = get_by("https://raw.githubusercontent.com/o/r/main/x", 10, "t", Instant::now()).unwrap_err();
        assert!(e.contains("timed out"), "{e}");
    }

    /// 07-F1 / 07-F4: the session never runs WPAD (AUTOMATIC_PROXY) and opens at all
    /// only with the TLS 1.2 floor and its timeouts set
    #[test]
    fn http_win_session_has_no_auto_proxy() {
        #[repr(C)]
        struct ProxyInfo {
            access: u32,
            proxy: *mut u16,
            bypass: *mut u16,
        }
        let s = session("t").expect("session with TLS floor");
        let mut pi = ProxyInfo { access: u32::MAX, proxy: std::ptr::null_mut(), bypass: std::ptr::null_mut() };
        let mut len = std::mem::size_of::<ProxyInfo>() as u32;
        // SAFETY: a WINHTTP_PROXY_INFO-sized buffer (WINHTTP_OPTION_PROXY = 38); the
        // strings it may hand back are leaked, this is a test
        let ok = unsafe { WinHttpQueryOption(s.0, 38, &mut pi as *mut ProxyInfo as *mut c_void, &mut len) } != 0;
        assert!(ok, "{}", std::io::Error::last_os_error());
        assert_ne!(pi.access, ACCESS_AUTOMATIC_PROXY, "no WPAD");
        assert_ne!(pi.access, u32::MAX);
    }
}
