// SPDX-License-Identifier: GPL-3.0-or-later
/*! agent-core: the Agent's streaming HTTP client (design §2.2). No new crate: the same platform
clients the plugin store uses — libsoup 3 on Linux, WinHTTP on Windows (http_win.rs), Apple's
/usr/bin/curl on macOS.

Rules, identical on every platform:
- the URL is an endpoint base already checked by cfg::norm_base (https to any host, plain http
  only to loopback), re-checked here (`check`) before anything is sent;
- NO redirect is followed: a 3xx is an error (the Authorization header must never follow one);
- the key is added in Rust as `Authorization: Bearer <key>` and is never in argv, a log line, an
  error string (`redact`) or an event;
- a response head comes first: a non-2xx returns `NetErr::Status` with at most ERR_BODY_MAX bytes
  of the body (never a header) and Retry-After; a 2xx body is handed to the sink chunk by chunk
  as it arrives (SSE), capped at RESP_MAX bytes and STREAM_DEADLINE;
- `Cancel` stops a request from another thread: libsoup's GCancellable / killing curl abort a
  blocked read at once; on Windows the flag is checked between reads (IO_TIMEOUT bounds it).
- crate::net_allowed (the app's offline switch / lockdown) is asked before every request, before any session or
  socket exists (`pre`; http_win::agent_send asks again; pinned by main.rs every_outbound_path_goes_through_the_choke_point);
- SSRF (#644 rules): a non-loopback endpoint must be https, name no private/local literal (`check`) and CONNECT to a
  public address (`connected_ok`, judged at CONNECTED before TLS on Linux). A loopback base URL is the user's explicit
  opt-in to a local server and must connect to loopback. Residual: WinHTTP and curl judge the URL, not the connected address.
*/
use super::keys::Key;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// per-I/O timeout: connect, first byte (a long prompt can take a while), each read
pub const IO_TIMEOUT_S: u32 = 120;
/// one whole streamed response
pub const STREAM_DEADLINE: Duration = Duration::from_secs(600);
/// one whole response body
pub const RESP_MAX: u64 = 64 * 1024 * 1024;
/// one request body (curl reads it from a config line; the other clients do not care)
pub const REQ_MAX: usize = 8 * 1024 * 1024;
/// the part of an error body kept for the error card
pub const ERR_BODY_MAX: usize = 16 * 1024;
const WHAT: &str = "Agent";
const UA: &str = concat!("opensidian/", env!("CARGO_PKG_VERSION"), " agent");

/// one request: POST with a JSON body, or GET (the /models helper)
pub struct Req<'a> {
    pub url: String,
    pub key: Option<&'a Key>,
    /// Some = POST application/json; None = GET
    pub body: Option<Vec<u8>>,
    /// connect, first byte, each read (IO_TIMEOUT_S for a model call)
    pub io_timeout_s: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum NetErr {
    /// the server answered with a non-2xx status
    Status { code: u32, retry_after: Option<u64>, body: String },
    /// the request was cancelled
    Cancelled,
    /// refused before or instead of a usable answer (offline switch, URL rule, redirect, key
    /// unfit for a header): retrying cannot help
    Refused(String),
    /// anything else (connect, TLS, timeout, cap); already redacted
    Other(String),
}

impl NetErr {
    pub fn text(&self) -> String {
        match self {
            NetErr::Status { code, body, .. } => format!("HTTP {code}: {body}"),
            NetErr::Cancelled => "cancelled".into(),
            NetErr::Refused(s) | NetErr::Other(s) => s.clone(),
        }
    }
}

/// the chunk sink: Err stops the read (the parser hit a cap)
pub type Sink<'s> = &'s mut dyn FnMut(&[u8]) -> Result<(), String>;

/// the network seam: the real clients below, a scripted fake in tests
pub trait Transport: Send + Sync {
    fn send(&self, req: &Req, cancel: &Cancel, sink: Sink) -> Result<(), NetErr>;
}

/// cancellation of one run, shared with the thread that reads
#[derive(Default)]
pub struct Cancel {
    flag: AtomicBool,
    hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Cancel {
    pub fn new() -> Cancel {
        Cancel::default()
    }
    pub fn is(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
    /// stop: set the flag and abort the blocked read, if one is armed
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        let h = self.hook.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(h) = h {
            h();
        }
    }
    /// what aborts the current read; runs at once if the run was already cancelled
    pub fn arm(&self, f: Box<dyn FnOnce() + Send>) {
        *self.hook.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
        if self.is() {
            let h = self.hook.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(h) = h {
                h();
            }
        }
    }
    pub fn disarm(&self) {
        self.hook.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

/// re-check the request URL: https, or http to loopback; no credentials
pub fn check(u: &str) -> Result<url::Url, String> {
    let url = url::Url::parse(u).map_err(|e| format!("{WHAT}: bad URL: {e}"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!("{WHAT}: no credentials in the URL"));
    }
    // a loopback base URL is the user's explicit opt-in to a local server (Ollama, llama.cpp);
    // every other endpoint follows the PDF-export egress rules (#644): https, no private/local literal
    if super::cfg::loopback(&url) {
        return match url.scheme() {
            "https" | "http" => Ok(url),
            _ => Err(format!("{WHAT}: https only (plain http only to this computer)")),
        };
    }
    let private = match url.host() {
        None => true,
        Some(url::Host::Ipv4(a)) => crate::pdfexport::ip_blocked(a.into()),
        Some(url::Host::Ipv6(a)) => crate::pdfexport::ip_blocked(a.into()),
        Some(url::Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            d.ends_with(".localhost")
        }
    };
    match url.scheme() {
        "https" if !private => Ok(url),
        "https" => Err(format!("{WHAT}: refused a private/local address (only this computer may be local: localhost, 127.0.0.1, ::1)")),
        _ => Err(format!("{WHAT}: https only (plain http only to this computer)")),
    }
}

/// the address a request actually connected to (judged before TLS and before a request byte, so a
/// DNS answer cannot rebind past `check`): a loopback base URL (the explicit local opt-in) must land
/// on loopback; every other endpoint must land on a public address (crate::pdfexport::ip_blocked).
/// Unknown => refused.
pub fn connected_ok(url: &url::Url, addr: Option<&str>) -> Result<(), String> {
    let a = addr.ok_or_else(|| format!("{WHAT}: connected address unknown"))?;
    let ip: std::net::IpAddr = a
        .parse()
        .or_else(|_| a.parse::<std::net::SocketAddr>().map(|s| s.ip()))
        .map_err(|_| format!("{WHAT}: unparsable connected address {a:?}"))?;
    let ip = match ip {
        std::net::IpAddr::V6(v) => v.to_ipv4_mapped().map(std::net::IpAddr::V4).unwrap_or(ip),
        v => v,
    };
    if super::cfg::loopback(url) {
        return if ip.is_loopback() { Ok(()) } else { Err(format!("{WHAT}: a local endpoint connected to non-loopback {ip}")) };
    }
    if crate::pdfexport::ip_blocked(ip) {
        return Err(format!("{WHAT}: refused connection to private/local address {ip}"));
    }
    Ok(())
}

/// a key may only ride in a header if it cannot break the header
pub fn header_safe(k: &str) -> bool {
    !k.is_empty() && k.trim() == k && k.bytes().all(|b| (0x20..0x7f).contains(&b))
}

/// remove the key, and anything shaped like an OpenAI-style secret, from text that may be shown,
/// logged or written to a session file (an endpoint can echo the key in an error message)
pub fn redact(text: &str, key: Option<&Key>) -> String {
    let mut t = text.to_string();
    if let Some(k) = key {
        if k.expose().len() >= 4 {
            t = t.replace(k.expose(), "<redacted>");
        }
    }
    // sk-… tokens (keep the prefix visible so the user sees which kind of key was meant)
    let b = t.as_bytes();
    let mut out = String::with_capacity(t.len());
    let mut i = 0;
    while i < b.len() {
        let word_start = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'-' || b[i - 1] == b'_');
        if word_start && b[i..].starts_with(b"sk-") {
            let mut j = i + 3;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'-' || b[j] == b'_' || b[j] == b'*' || b[j] == b'.') {
                j += 1;
            }
            out.push_str("<redacted>");
            i = j;
            continue;
        }
        let ch = t[i..].chars().next().unwrap_or('\u{fffd}');
        out.push(ch);
        i += ch.len_utf8().max(1);
    }
    out
}

/// the error body kept for a card: UTF-8 (lossy), at most ERR_BODY_MAX bytes, redacted
pub fn err_body(raw: &[u8], key: Option<&Key>) -> String {
    let cut = &raw[..raw.len().min(ERR_BODY_MAX)];
    redact(String::from_utf8_lossy(cut).trim(), key)
}

/// status, Retry-After (seconds) of one response head as `curl -i` prints it
pub fn parse_head(head: &[u8]) -> Option<(u32, Option<u64>)> {
    let text = String::from_utf8_lossy(head);
    let mut lines = text.split('\n').map(|l| l.trim_end_matches('\r'));
    let mut parts = lines.next()?.split_whitespace();
    if !parts.next()?.starts_with("HTTP/") {
        return None;
    }
    let code: u32 = parts.next()?.parse().ok()?;
    let mut ra = None;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            if k.trim().eq_ignore_ascii_case("retry-after") {
                ra = v.trim().parse().ok();
            }
        }
    }
    Some((code, ra))
}

/// a curl config-file string: quoted, with curl's escapes; None when the text has a control
/// character curl cannot carry (serde_json never produces one)
#[cfg(any(test, target_os = "macos"))]
pub fn curl_quote(s: &str) -> Option<String> {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => return None,
            c => o.push(c),
        }
    }
    o.push('"');
    Some(o)
}

/// the curl config (read from stdin, never argv) of one request
#[cfg(any(test, target_os = "macos"))]
pub fn curl_config(url: &str, key: Option<&Key>, body: Option<&[u8]>) -> Result<String, String> {
    let q = |s: &str| curl_quote(s).ok_or_else(|| format!("{WHAT}: a control character in the request"));
    let mut c = format!("url = {}\n", q(url)?);
    c.push_str(&format!("user-agent = {}\n", q(UA)?));
    c.push_str("header = \"Expect:\"\n");
    c.push_str("header = \"Accept: text/event-stream, application/json\"\n");
    if let Some(k) = key {
        if !header_safe(k.expose()) {
            return Err(format!("{WHAT}: the stored API key has characters a header cannot carry"));
        }
        c.push_str(&format!("header = {}\n", q(&format!("Authorization: Bearer {}", k.expose()))?));
    }
    if let Some(b) = body {
        let s = std::str::from_utf8(b).map_err(|_| format!("{WHAT}: the request is not UTF-8"))?;
        c.push_str("header = \"Content-Type: application/json\"\n");
        c.push_str(&format!("data-binary = {}\n", q(s)?));
    }
    Ok(c)
}

fn pre(req: &Req) -> Result<url::Url, NetErr> {
    crate::net_allowed(WHAT).map_err(NetErr::Refused)?;
    let u = check(&req.url).map_err(NetErr::Refused)?;
    if req.body.as_ref().is_some_and(|b| b.len() > REQ_MAX) {
        return Err(NetErr::Refused(format!("{WHAT}: the request is over {} MiB; start a new session", REQ_MAX >> 20)));
    }
    if req.key.is_some_and(|k| !header_safe(k.expose())) {
        return Err(NetErr::Refused(format!("{WHAT}: the stored API key has characters a header cannot carry")));
    }
    Ok(u)
}

/// the platform client
pub struct Os;

#[cfg(target_os = "linux")]
impl Transport for Os {
    fn send(&self, req: &Req, cancel: &Cancel, sink: Sink) -> Result<(), NetErr> {
        use soup::glib::translate::IntoGlib;
        use soup::prelude::*;
        let url = pre(req)?;
        let host = url.host_str().unwrap_or("?").to_string();
        let red = |e: String| NetErr::Other(redact(&e, req.key));
        let sess = soup::Session::new();
        sess.set_timeout(req.io_timeout_s);
        sess.set_idle_timeout(req.io_timeout_s);
        sess.set_user_agent(UA);
        let msg = soup::Message::new(if req.body.is_some() { "POST" } else { "GET" }, url.as_str()).map_err(|_| red(format!("{WHAT}: bad request URL")))?;
        msg.set_flags(soup::MessageFlags::NO_REDIRECT);
        if let Some(h) = msg.request_headers() {
            h.append("Accept", "text/event-stream, application/json");
            if let Some(k) = req.key {
                h.append("Authorization", &format!("Bearer {}", k.expose()));
            }
        }
        if let Some(b) = &req.body {
            let bytes = soup::glib::Bytes::from(&b[..]);
            msg.set_request_body_from_bytes(Some("application/json"), Some(&bytes));
        }
        let gc = soup::gio::Cancellable::new();
        {
            let gc = gc.clone();
            cancel.arm(Box::new(move || gc.cancel()));
        }
        // #644: judge the address this request actually connected to, at CONNECTED (before TLS and
        // before a request byte); a refused address cancels the send
        let refused: std::rc::Rc<std::cell::RefCell<Option<String>>> = Default::default();
        {
            use soup::gio::prelude::*;
            let (gc, refused, url) = (gc.clone(), refused.clone(), url.clone());
            // raw "network-event" through glib Values, NOT soup-rs connect_network_event: its
            // trampoline borrows the GIOStream argument as non-null, and libsoup passes NULL for
            // some events (RESOLVING…), which aborted the app (panic in a function that cannot
            // unwind, box run agm1). Option<IOStream> takes the NULL as None.
            msg.connect_local("network-event", false, move |v| {
                let ev = v.get(1).and_then(|x| x.get::<soup::gio::SocketClientEvent>().ok());
                if ev != Some(soup::gio::SocketClientEvent::Connected) {
                    return None;
                }
                let io = v.get(2).and_then(|x| x.get::<Option<soup::gio::IOStream>>().ok()).flatten();
                let addr = io
                    .as_ref()
                    .and_then(|s| s.downcast_ref::<soup::gio::SocketConnection>())
                    .and_then(|c| c.remote_address().ok())
                    .and_then(|a| a.downcast::<soup::gio::InetSocketAddress>().ok())
                    .map(|a| a.address().to_str().to_string());
                if let Err(e) = connected_ok(&url, addr.as_deref()) {
                    *refused.borrow_mut() = Some(e);
                    gc.cancel();
                }
                None
            });
        }
        let out = (|| {
            let sent = sess.send(&msg, Some(&gc));
            if let Some(e) = refused.borrow_mut().take() {
                return Err(NetErr::Refused(e));
            }
            let stream = sent.map_err(|e| if cancel.is() { NetErr::Cancelled } else { red(format!("{WHAT}: {host} — {e}")) })?;
            let code = msg.status().into_glib() as u32;
            let retry_after = msg.response_headers().and_then(|h| h.one("Retry-After")).and_then(|s| s.trim().parse().ok());
            let mut buf = vec![0u8; 64 * 1024];
            let mut got: u64 = 0;
            let start = std::time::Instant::now();
            let ok = (200..300).contains(&code);
            let mut err = Vec::new();
            if (300..400).contains(&code) {
                let _ = stream.close(soup::gio::Cancellable::NONE);
                return Err(NetErr::Refused(format!("{WHAT}: {host} answered with a redirect (HTTP {code}); not followed — set the final URL as the base")));
            }
            loop {
                if cancel.is() {
                    return Err(NetErr::Cancelled);
                }
                if start.elapsed() > STREAM_DEADLINE {
                    return Err(NetErr::Other(format!("{WHAT}: {host}: the response took over {} min", STREAM_DEADLINE.as_secs() / 60)));
                }
                let n = stream.read(&mut buf[..], Some(&gc)).map_err(|e| if cancel.is() { NetErr::Cancelled } else { red(format!("{WHAT}: {host}: read: {e}")) })?;
                if n == 0 {
                    break;
                }
                got += n as u64;
                if ok {
                    if got > RESP_MAX {
                        return Err(NetErr::Other(format!("{WHAT}: {host}: the response is over {} MiB", RESP_MAX >> 20)));
                    }
                    sink(&buf[..n]).map_err(red)?;
                } else {
                    err.extend_from_slice(&buf[..n]);
                    if err.len() >= ERR_BODY_MAX {
                        break;
                    }
                }
            }
            let _ = stream.close(soup::gio::Cancellable::NONE);
            if ok {
                Ok(())
            } else {
                Err(NetErr::Status { code, retry_after, body: err_body(&err, req.key) })
            }
        })();
        cancel.disarm();
        out
    }
}

#[cfg(target_os = "macos")]
impl Transport for Os {
    fn send(&self, req: &Req, cancel: &Cancel, sink: Sink) -> Result<(), NetErr> {
        use std::io::{Read, Write};
        use std::process::{Command, Stdio};
        use std::sync::Arc;
        const MAX_HEAD: usize = 64 * 1024;
        let url = pre(req)?;
        let host = url.host_str().unwrap_or("?").to_string();
        let red = |e: String| NetErr::Other(redact(&e, req.key));
        let conf = curl_config(url.as_str(), req.key, req.body.as_deref()).map_err(red)?;
        let io = req.io_timeout_s.to_string();
        let mut c = Command::new("/usr/bin/curl");
        c.arg("-q") // must be first: no ~/.curlrc
            .args(["--silent", "--show-error", "--no-buffer", "--globoff", "--max-redirs", "0", "--include", "--suppress-connect-headers"])
            .args(["--proto", if url.scheme() == "http" { "=http" } else { "=https" }])
            .args(["--connect-timeout", &io, "--speed-limit", "1", "--speed-time", &io])
            .args(["--max-time", &STREAM_DEADLINE.as_secs().to_string()])
            .args(["--config", "-"]) // url, headers (the key) and body: stdin, never argv
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| NetErr::Other(format!("{WHAT}: cannot run /usr/bin/curl: {e}")))?;
        let mut stdin = child.stdin.take().expect("piped");
        let mut stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let child = Arc::new(Mutex::new(child));
        {
            let ch = child.clone();
            cancel.arm(Box::new(move || {
                let _ = ch.lock().unwrap_or_else(|e| e.into_inner()).kill();
            }));
        }
        let writer = std::thread::spawn(move || {
            let _ = stdin.write_all(conf.as_bytes());
        });
        let stop = |child: &Arc<Mutex<std::process::Child>>| {
            let mut c = child.lock().unwrap_or_else(|e| e.into_inner());
            let _ = c.kill();
            let _ = c.wait();
        };
        let out = (|| {
            let mut buf = Vec::new();
            let mut chunk = vec![0u8; 64 * 1024];
            // the head (a 1xx head is skipped)
            let (code, retry_after) = loop {
                let split = loop {
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    if buf.len() > MAX_HEAD {
                        return Err(NetErr::Other(format!("{WHAT}: {host}: response head over {MAX_HEAD} bytes")));
                    }
                    let n = stdout.read(&mut chunk).map_err(|e| NetErr::Other(format!("{WHAT}: read: {e}")))?;
                    if n == 0 {
                        if cancel.is() {
                            return Err(NetErr::Cancelled);
                        }
                        // curl's stderr pipe, bounded (a pipe, not a path: no vault read)
                        let mut e = Vec::new();
                        let _ = Read::take(&mut stderr, 4096).read_to_end(&mut e);
                        let e = String::from_utf8_lossy(&e);
                        let e = e.lines().find(|l| !l.trim().is_empty()).unwrap_or("no response").trim().to_string();
                        return Err(red(format!("{WHAT}: {host} — {e}")));
                    }
                    buf.extend_from_slice(&chunk[..n]);
                };
                let head = parse_head(&buf[..split]).ok_or_else(|| NetErr::Other(format!("{WHAT}: {host}: not an HTTP response")))?;
                buf.drain(..split);
                if !(100..200).contains(&head.0) {
                    break head;
                }
            };
            if (300..400).contains(&code) {
                return Err(NetErr::Refused(format!("{WHAT}: {host} answered with a redirect (HTTP {code}); not followed — set the final URL as the base")));
            }
            let ok = (200..300).contains(&code);
            let mut got = buf.len() as u64;
            if ok && !buf.is_empty() {
                sink(&buf).map_err(red)?;
            }
            loop {
                if cancel.is() {
                    return Err(NetErr::Cancelled);
                }
                if ok && got > RESP_MAX {
                    return Err(NetErr::Other(format!("{WHAT}: {host}: the response is over {} MiB", RESP_MAX >> 20)));
                }
                if !ok && buf.len() >= ERR_BODY_MAX {
                    break;
                }
                let n = stdout.read(&mut chunk).map_err(|e| NetErr::Other(format!("{WHAT}: read: {e}")))?;
                if n == 0 {
                    break;
                }
                got += n as u64;
                if ok {
                    sink(&chunk[..n]).map_err(red)?;
                } else {
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
            if !ok {
                return Err(NetErr::Status { code, retry_after, body: err_body(&buf, req.key) });
            }
            let st = child.lock().unwrap_or_else(|e| e.into_inner()).wait().map_err(|e| NetErr::Other(format!("{WHAT}: curl: {e}")))?;
            if cancel.is() {
                return Err(NetErr::Cancelled);
            }
            if !st.success() {
                return Err(NetErr::Other(format!("{WHAT}: {host}: the stream was cut (curl exit {})", st.code().unwrap_or(-1))));
            }
            Ok(())
        })();
        cancel.disarm();
        stop(&child);
        let _ = writer.join();
        out
    }
}

#[cfg(windows)]
impl Transport for Os {
    fn send(&self, req: &Req, cancel: &Cancel, sink: Sink) -> Result<(), NetErr> {
        let url = pre(req)?;
        crate::http_win::agent_send(&url, req, cancel, sink)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
impl Transport for Os {
    fn send(&self, req: &Req, _cancel: &Cancel, _sink: Sink) -> Result<(), NetErr> {
        pre(req)?;
        Err(NetErr::Other(format!("{WHAT}: no network client on this platform")))
    }
}

#[cfg(test)]
pub mod fake {
    //! a scripted transport: each send pops the next answer and records the request
    use super::*;
    use std::sync::Arc;

    pub enum Answer {
        /// 2xx: these chunks, in order
        Ok(Vec<Vec<u8>>),
        Status(u32, Option<u64>, &'static str),
        Fail(&'static str),
    }

    #[derive(Clone, Default)]
    pub struct Fake {
        pub script: Arc<Mutex<Vec<Answer>>>,
        /// (url, Authorization value, body) per request
        pub seen: Arc<Mutex<Vec<(String, Option<String>, Option<String>)>>>,
        /// cancel the run after this many chunks of the CURRENT answer
        pub cancel_after: Arc<Mutex<Option<usize>>>,
    }

    impl Fake {
        pub fn new(script: Vec<Answer>) -> Fake {
            let f = Fake::default();
            *f.script.lock().unwrap() = script;
            f
        }
        pub fn bodies(&self) -> Vec<serde_json::Value> {
            self.seen.lock().unwrap().iter().filter_map(|s| s.2.as_deref().and_then(|b| serde_json::from_str(b).ok())).collect()
        }
    }

    impl Transport for Fake {
        fn send(&self, req: &Req, cancel: &Cancel, sink: Sink) -> Result<(), NetErr> {
            check(&req.url).map_err(NetErr::Other)?;
            self.seen.lock().unwrap().push((
                req.url.clone(),
                req.key.map(|k| format!("Bearer {}", k.expose())),
                req.body.as_ref().map(|b| String::from_utf8_lossy(b).into_owned()),
            ));
            let a = {
                let mut s = self.script.lock().unwrap();
                if s.is_empty() {
                    return Err(NetErr::Other("fake: script exhausted".into()));
                }
                s.remove(0)
            };
            match a {
                Answer::Ok(chunks) => {
                    for (i, c) in chunks.iter().enumerate() {
                        if *self.cancel_after.lock().unwrap() == Some(i) {
                            cancel.cancel();
                        }
                        if cancel.is() {
                            return Err(NetErr::Cancelled);
                        }
                        sink(c).map_err(NetErr::Other)?;
                    }
                    Ok(())
                }
                Answer::Status(code, retry_after, body) => Err(NetErr::Status { code, retry_after, body: err_body(body.as_bytes(), req.key) }),
                Answer::Fail(e) => Err(NetErr::Other(e.into())),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(s: &str) -> Key {
        Key::for_test(s)
    }

    #[test]
    fn agentchat_net_check_allows_https_and_loopback_http_only() {
        assert!(check("https://api.example.com/v1/chat/completions").is_ok());
        assert!(check("http://127.0.0.1:8080/v1/chat/completions").is_ok());
        assert!(check("http://localhost:1/x").is_ok());
        assert!(check("http://[::1]:1/x").is_ok());
        assert!(check("http://example.com/x").is_err());
        assert!(check("http://10.0.0.1/x").is_err());
        assert!(check("https://u:p@example.com/x").is_err());
        assert!(check("ftp://example.com/x").is_err());
        assert!(check("file:///etc/passwd").is_err());
        // #644 egress: a non-loopback endpoint never names a private/local address
        for u in ["https://10.0.0.1/v1", "https://192.168.1.5/v1", "https://169.254.169.254/latest", "https://100.64.0.1/v1", "https://[fd00::1]/v1", "https://[::ffff:10.0.0.1]/v1", "https://a.localhost/v1", "https://0.0.0.0/v1"] {
            assert!(check(u).is_err(), "accepted {u}");
        }
        assert!(check("https://127.0.0.1:8443/v1").is_ok(), "an explicit local https endpoint is the opt-in");
    }

    #[test]
    fn the_connected_address_is_judged() {
        let remote = url::Url::parse("https://api.example.com/v1").unwrap();
        let local = url::Url::parse("http://127.0.0.1:11434/v1").unwrap();
        assert!(connected_ok(&remote, Some("93.184.216.34")).is_ok());
        assert!(connected_ok(&remote, Some("[2606:2800:220:1::1]:443")).is_ok());
        for a in ["127.0.0.1", "10.1.2.3", "192.168.0.10", "169.254.169.254", "100.64.1.1", "fd12::1", "::ffff:10.0.0.1", "::1", "0.0.0.0"] {
            assert!(connected_ok(&remote, Some(a)).is_err(), "remote endpoint reached {a}");
        }
        assert!(connected_ok(&remote, None).is_err(), "unknown address accepted");
        assert!(connected_ok(&remote, Some("nonsense")).is_err());
        assert!(connected_ok(&local, Some("127.0.0.1")).is_ok());
        assert!(connected_ok(&local, Some("::1")).is_ok());
        assert!(connected_ok(&local, Some("::ffff:127.0.0.1")).is_ok());
        assert!(connected_ok(&local, Some("93.184.216.34")).is_err(), "a local endpoint landed off this computer");
        assert!(connected_ok(&local, Some("192.168.0.10")).is_err());
    }

    #[test]
    fn agentchat_net_redacts_the_key_and_sk_tokens() {
        let k = key("sk-test-AGENTKEY-0123456789");
        let t = redact("Incorrect API key provided: sk-test-AGENTKEY-0123456789. Also sk-abc***xyz here; task-sk-no", Some(&k));
        assert!(!t.contains("AGENTKEY"));
        assert!(!t.contains("sk-abc"));
        assert!(t.contains("task-sk-no"), "{t}");
        assert_eq!(redact("plain-key-xyz in text", Some(&key("plain-key-xyz"))), "<redacted> in text");
        assert_eq!(redact("héllo — ünïcode", None), "héllo — ünïcode");
        let e = err_body(&vec![b'a'; ERR_BODY_MAX * 2], None);
        assert_eq!(e.len(), ERR_BODY_MAX);
    }

    #[test]
    fn agentchat_net_header_safe_refuses_header_injection() {
        assert!(header_safe("sk-abc_DEF.123"));
        assert!(!header_safe(""));
        assert!(header_safe("a b"));
        assert!(!header_safe(" ab"));
        assert!(!header_safe("abc\r\nX-Evil: 1"));
        assert!(!header_safe("é"));
    }

    #[test]
    fn agentchat_net_parse_head_reads_status_and_retry_after() {
        assert_eq!(parse_head(b"HTTP/1.1 429 Too Many\r\nRetry-After: 7\r\n\r\n"), Some((429, Some(7))));
        assert_eq!(parse_head(b"HTTP/2 200\r\ncontent-type: text/event-stream\r\n\r\n"), Some((200, None)));
        assert_eq!(parse_head(b"garbage"), None);
    }

    #[test]
    fn agentchat_net_curl_config_quotes_and_keeps_the_key_off_argv() {
        let k = key("sk-test-1");
        let c = curl_config("https://h/v1/chat/completions", Some(&k), Some(br#"{"a":"q\"uo\\te\nx"}"#)).unwrap();
        assert!(c.contains("header = \"Authorization: Bearer sk-test-1\"\n"));
        assert!(c.contains(r#"data-binary = "{\"a\":\"q\\\"uo\\\\te\\nx\"}""#), "{c}");
        assert!(c.contains("header = \"Expect:\""));
        assert_eq!(curl_quote("a\u{1}b"), None);
        assert!(curl_config("https://h/", Some(&key("bad\tkey")), None).is_err());
    }

    #[test]
    fn agentchat_net_cancel_runs_the_hook_once_even_when_armed_late() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::Arc;
        let n = Arc::new(AtomicUsize::new(0));
        let c = Cancel::new();
        let m = n.clone();
        c.arm(Box::new(move || {
            m.fetch_add(1, Ordering::SeqCst);
        }));
        c.cancel();
        c.cancel();
        assert_eq!(n.load(Ordering::SeqCst), 1);
        assert!(c.is());
        let m = n.clone();
        c.arm(Box::new(move || {
            m.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(n.load(Ordering::SeqCst), 2, "armed after cancel -> fires at once");
    }
}
