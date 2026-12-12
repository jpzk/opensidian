// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* cp-browser: the community plugin store behind Settings > Community plugins > Browse.

   Every byte the browser shows or installs is fetched HERE, by Rust; the page
   only ever sees the parsed result. The page has no network capability of its
   own for this (CSP connect-src stays as it is).

   Egress rules (all in `check_url`, applied to EVERY hop, redirects included):
     - https only, default port only, no userinfo, a DNS name (never an IP);
     - the host is one of ALLOWED_HOSTS, compared exactly (no suffix match);
     - redirects are followed by hand (libsoup's own follower is OFF), at most
       MAX_REDIRECTS, each Location re-checked before it is requested;
     - a per-I/O timeout (IO_TIMEOUT_S) and a whole-request deadline;
     - a byte cap per kind of file, enforced while reading (a lying or absent
       Content-Length does not get past it);
     - no token, no cookie jar, no auth: the requests are anonymous.

   Gate determinism: OPENSIDIAN_PLUGIN_STORE_BASE=http://127.0.0.1:<port> (a
   loopback origin only; anything else is ignored with a stderr line) maps every
   ALREADY-CHECKED logical URL https://<host>/<path> to <base>/<host>/<path>, so
   a static fixture mirror answers. The allowlist still runs on the logical URL,
   which is what makes the negative cases testable against the mirror.

   Install and update ask first (install_consented): everything is fetched and
   checked into memory, then ONE native question (consent::Kind::StoreInstall,
   Cancel is the default, page script cannot answer it) shows the plugin's name,
   id and author, the repository and its URL, the release tag and date, the
   commit the tag points to (or "unknown"), the version change of an update and
   the sha256 of each file; only Install writes the files and pins exactly them.
   Cancel writes nothing. One install at a time; a short pause after a Cancel.

   Install never trusts or enables anything: it writes main.js, manifest.json
   and (when the release has one) styles.css into <vault>/.obsidian/plugins/<id>/
   and a record of what it wrote (SIDECAR, sha256 per file). Restricted mode and
   the enable toggle stay the user's own acts (plugins.rs / plugins_set). */

use crate::plugins;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const ALLOWED_HOSTS: &[&str] = &[
    "github.com",
    "api.github.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
pub const BASE_ENV: &str = "OPENSIDIAN_PLUGIN_STORE_BASE";
const LIST_URL: &str = "https://raw.githubusercontent.com/obsidianmd/obsidian-releases/HEAD/community-plugins.json";
const STATS_URL: &str = "https://raw.githubusercontent.com/obsidianmd/obsidian-releases/HEAD/community-plugin-stats.json";
/// the same literal as a macro, so a compile-time label (settings.rs API_LABEL) can
/// concat! it without a second copy
#[macro_export]
macro_rules! compat_app_version {
    () => {
        "1.14.4"
    };
}
/// the Obsidian plugin API version this build implements -- the ONE source of truth.
/// ui/plugins/api-core.js API_VERSION and ui/plugins/node-desktop.js appVersion carry the
/// same literal; compat_version_matches_the_js_api fails T0 on drift. Shown in Settings >
/// General ("Plugin API version"). A manifest asking for more is refused.
pub const COMPAT_APP_VERSION: &str = compat_app_version!();
/// what install writes next to the plugin: where each file came from + its sha256
pub const SIDECAR: &str = "opensidian-install.json";
pub(crate) const MAX_REDIRECTS: usize = 5;
pub(crate) const IO_TIMEOUT_S: u32 = 20;
pub(crate) const DEADLINE: Duration = Duration::from_secs(180);
const MAX_LIST: u64 = 32 * 1024 * 1024;
const MAX_API_JSON: u64 = 2 * 1024 * 1024;
const MAX_README: u64 = 1024 * 1024;
const MAX_MANIFEST: u64 = 256 * 1024;
const CACHE_FOR: Duration = Duration::from_secs(600);

/* ---------------------------------------------------------------- egress */

/// the one egress check: Ok(url) only for an https URL on an allowlisted host
pub fn check_url(u: &str) -> Result<url::Url, String> {
    let p = url::Url::parse(u).map_err(|_| format!("refused: not a URL: {u:?}"))?;
    if p.scheme() != "https" {
        return Err(format!("refused: not https: {p}"));
    }
    if !p.username().is_empty() || p.password().is_some() {
        return Err(format!("refused: credentials in URL for host {}", p.host_str().unwrap_or("?")));
    }
    if p.port().is_some() {
        return Err(format!("refused: non-default port in {p}"));
    }
    let host = match p.host() {
        Some(url::Host::Domain(h)) => h.to_string(),
        _ => return Err(format!("refused: no DNS host in {p}")),
    };
    if !ALLOWED_HOSTS.contains(&host.as_str()) {
        return Err(format!("refused: host {host} is not on the plugin store allowlist"));
    }
    Ok(p)
}

/// the loopback fixture mirror, if the env names a valid one
pub(crate) fn mirror_base() -> Option<url::Url> {
    let raw = std::env::var(BASE_ENV).ok().filter(|s| !s.is_empty())?;
    match parse_mirror(&raw) {
        Some(u) => Some(u),
        None => {
            eprintln!("[plugin-store] {BASE_ENV}={raw:?} ignored: only an http(s) loopback origin is accepted");
            None
        }
    }
}

pub fn parse_mirror(raw: &str) -> Option<url::Url> {
    let u = url::Url::parse(raw).ok()?;
    let loopback = match u.host() {
        Some(url::Host::Ipv4(a)) => a.is_loopback(),
        Some(url::Host::Ipv6(a)) => a.is_loopback(),
        Some(url::Host::Domain(d)) => d == "localhost",
        None => false,
    };
    (matches!(u.scheme(), "http" | "https") && loopback && u.username().is_empty() && u.password().is_none()).then_some(u)
}

/// what is actually requested for a CHECKED logical URL
pub fn wire_url(logical: &url::Url, base: Option<&url::Url>) -> String {
    match base {
        None => logical.to_string(),
        Some(b) => format!("{}/{}{}", b.as_str().trim_end_matches('/'), logical.host_str().unwrap_or(""), logical.path()),
    }
}

/// a redirect: Location resolved against the LOGICAL url (a mirror's absolute
/// Location under its own base maps back to the logical host), then re-checked
pub fn next_hop(cur: &url::Url, loc: &str, base: Option<&url::Url>) -> Result<url::Url, String> {
    if let Some(b) = base {
        let bs = b.as_str().trim_end_matches('/');
        if let Some(rest) = loc.strip_prefix(bs) {
            return check_url(&format!("https:/{rest}"));
        }
    }
    let next = cur.join(loc).map_err(|_| format!("refused: bad redirect Location {loc:?}"))?;
    check_url(next.as_str())
}

#[cfg(target_os = "linux")]
pub fn http_get(logical: &str, cap: u64, what: &str) -> Result<Vec<u8>, String> {
    use soup::glib::translate::IntoGlib;
    use soup::prelude::*;
    crate::net_allowed(what)?; // #144 toggle 3: the choke point, before any session exists
    let base = mirror_base();
    let mut cur = check_url(logical)?;
    let sess = soup::Session::new();
    sess.set_timeout(IO_TIMEOUT_S);
    sess.set_idle_timeout(IO_TIMEOUT_S);
    sess.set_user_agent(concat!("opensidian/", env!("CARGO_PKG_VERSION"), " plugin-browser"));
    let deadline = Instant::now() + DEADLINE;
    for _ in 0..=MAX_REDIRECTS {
        let wire = wire_url(&cur, base.as_ref());
        let msg = soup::Message::new("GET", &wire).map_err(|_| format!("{what}: bad request URL {cur}"))?;
        msg.set_flags(soup::MessageFlags::NO_REDIRECT);
        if cur.host_str() == Some("api.github.com") {
            if let Some(h) = msg.request_headers() {
                h.append("Accept", "application/vnd.github+json");
            }
        }
        let stream = sess
            .send(&msg, soup::gio::Cancellable::NONE)
            .map_err(|e| format!("{what}: {} — {e}", cur.host_str().unwrap_or("?")))?;
        let code = msg.status().into_glib() as u32;
        if (300..400).contains(&code) && code != 304 {
            let loc = msg.response_headers().and_then(|h| h.one("Location")).map(|s| s.to_string());
            let _ = stream.close(soup::gio::Cancellable::NONE);
            let loc = loc.ok_or_else(|| format!("{what}: HTTP {code} without a Location"))?;
            cur = next_hop(&cur, &loc, base.as_ref()).map_err(|e| format!("{what}: redirect {e}"))?;
            continue;
        }
        if code != 200 {
            let _ = stream.close(soup::gio::Cancellable::NONE);
            let hint = if (code == 403 || code == 429) && cur.host_str() == Some("api.github.com") {
                " (GitHub's anonymous API rate limit; try again later)"
            } else {
                ""
            };
            return Err(format!("{what}: HTTP {code} from {}{hint}", cur.host_str().unwrap_or("?")));
        }
        let declared = msg.response_headers().map(|h| h.content_length()).unwrap_or(0);
        if declared > 0 && declared as u64 > cap {
            let _ = stream.close(soup::gio::Cancellable::NONE);
            return Err(format!("refused: {what} is {declared} bytes, over the {cap}-byte cap"));
        }
        let mut out = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if Instant::now() > deadline {
                return Err(format!("{what}: timed out"));
            }
            let n = stream.read(&mut buf[..], soup::gio::Cancellable::NONE).map_err(|e| format!("{what}: read: {e}"))?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
            if out.len() as u64 > cap {
                let _ = stream.close(soup::gio::Cancellable::NONE);
                return Err(format!("refused: {what} is larger than the {cap}-byte cap"));
            }
        }
        return Ok(out);
    }
    Err(format!("{what}: more than {MAX_REDIRECTS} redirects"))
}

/// the status code, Location and Content-Length of one HTTP response head (the bytes before the
/// blank line, as `curl -i` prints them); None when it is not an HTTP status line
#[cfg(any(test, target_os = "macos"))]
pub fn parse_head(head: &[u8]) -> Option<(u32, Option<String>, Option<u64>)> {
    let text = String::from_utf8_lossy(head);
    let mut lines = text.split("\r\n").flat_map(|l| l.split('\n'));
    let status = lines.next()?;
    let mut parts = status.split_whitespace();
    if !parts.next()?.starts_with("HTTP/") {
        return None;
    }
    let code: u32 = parts.next()?.parse().ok()?;
    let (mut loc, mut len) = (None, None);
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "location" => loc = Some(v.trim().to_string()),
                "content-length" => len = v.trim().parse().ok(),
                _ => {}
            }
        }
    }
    Some((code, loc, len))
}

/// macOS: libsoup does not exist here, so each hop is one run of Apple's /usr/bin/curl (SIP-protected,
/// absolute path, fixed arguments, no new crate). The egress rules are unchanged and stay in Rust:
/// check_url on every hop; curl follows NO redirect (--max-redirs 0, no -L), next_hop re-checks each
/// Location; --proto limits the scheme (http only for the loopback mirror); -q skips ~/.curlrc.
/// Like the libsoup client, the response HEAD is read first (`-i`): a redirect is followed without
/// reading its body, a non-200 is an error, a declared length over the cap is refused, and the cap
/// is enforced again while the body is read. curl must exit 0: a transfer cut short is an error,
/// never a truncated success. Anonymous: no cookies, no auth.
#[cfg(target_os = "macos")]
pub fn http_get(logical: &str, cap: u64, what: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    const MAX_HEAD: usize = 64 * 1024;
    crate::net_allowed(what)?; // #144 toggle 3: the choke point, before any request exists
    let base = mirror_base();
    let mut cur = check_url(logical)?;
    let deadline = Instant::now() + DEADLINE;
    let io = IO_TIMEOUT_S.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(format!("{what}: timed out"));
        }
        let wire = wire_url(&cur, base.as_ref());
        let mut c = Command::new("/usr/bin/curl");
        c.arg("-q") // must be first: no ~/.curlrc
            .args(["--silent", "--show-error", "--globoff", "--max-redirs", "0", "--include", "--suppress-connect-headers"])
            .args(["--proto", if base.is_some() { "=http,https" } else { "=https" }])
            .args(["--connect-timeout", &io, "--speed-limit", "1", "--speed-time", &io])
            .args(["--max-time", &format!("{:.0}", left.as_secs_f64().ceil())])
            .args(["--user-agent", concat!("opensidian/", env!("CARGO_PKG_VERSION"), " plugin-browser")]);
        if cur.host_str() == Some("api.github.com") {
            c.args(["--header", "Accept: application/vnd.github+json"]);
        }
        c.arg("--url").arg(&wire).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| format!("{what}: cannot run /usr/bin/curl: {e}"))?;
        let mut stdout = child.stdout.take().expect("piped");
        let host = cur.host_str().unwrap_or("?").to_string();
        let stop = |child: &mut std::process::Child| {
            let _ = child.kill();
            let _ = child.wait();
        };
        let curl_err = |child: &mut std::process::Child| {
            let mut e = String::new();
            if let Some(mut s) = child.stderr.take() {
                let _ = s.read_to_string(&mut e);
            }
            e.lines().find(|l| !l.trim().is_empty()).unwrap_or("no response").trim().to_string()
        };
        // 1. the head
        let mut buf = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        let split = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            if buf.len() > MAX_HEAD {
                stop(&mut child);
                return Err(format!("{what}: {host}: response head over {MAX_HEAD} bytes"));
            }
            let n = stdout.read(&mut chunk).map_err(|e| format!("{what}: read: {e}"))?;
            if n == 0 {
                let msg = curl_err(&mut child);
                let _ = child.wait();
                return Err(format!("{what}: {host} — {msg}"));
            }
            buf.extend_from_slice(&chunk[..n]);
        };
        let Some((code, loc, len)) = parse_head(&buf[..split]) else {
            stop(&mut child);
            return Err(format!("{what}: {host}: not an HTTP response"));
        };
        // 2. a redirect: its body is never read
        if (300..400).contains(&code) && code != 304 {
            stop(&mut child);
            let loc = loc.filter(|l| !l.is_empty()).ok_or_else(|| format!("{what}: HTTP {code} without a Location"))?;
            cur = next_hop(&cur, &loc, base.as_ref()).map_err(|e| format!("{what}: redirect {e}"))?;
            continue;
        }
        if code != 200 {
            stop(&mut child);
            let hint = if (code == 403 || code == 429) && cur.host_str() == Some("api.github.com") {
                " (GitHub's anonymous API rate limit; try again later)"
            } else {
                ""
            };
            return Err(format!("{what}: HTTP {code} from {host}{hint}"));
        }
        if len.is_some_and(|l| l > cap) {
            stop(&mut child);
            return Err(format!("refused: {what} is {} bytes, over the {cap}-byte cap", len.unwrap_or(0)));
        }
        // 3. the body, capped while it is read
        let mut out = buf.split_off(split);
        loop {
            if out.len() as u64 > cap {
                stop(&mut child);
                return Err(format!("refused: {what} is larger than the {cap}-byte cap"));
            }
            let n = stdout.read(&mut chunk).map_err(|e| format!("{what}: read: {e}"))?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..n]);
        }
        // 4. curl itself must report success: a transfer cut short is not a body
        let status = child.wait().map_err(|e| format!("{what}: curl: {e}"))?;
        if !status.success() {
            return Err(format!("{what}: {host}: transfer failed (curl exit {}) — {}", status.code().unwrap_or(-1), curl_err(&mut child)));
        }
        if len.is_some_and(|l| l != out.len() as u64) {
            return Err(format!("{what}: {host}: got {} of {} bytes", out.len(), len.unwrap_or(0)));
        }
        return Ok(out);
    }
    Err(format!("{what}: more than {MAX_REDIRECTS} redirects"))
}

/// Windows: WinHTTP (http_win.rs) — what the system already ships, as libsoup is on Linux: TLS
/// by Schannel, the system's trust store and proxy, no TLS stack in the binary. Same egress rules
/// as the libsoup client: check_url on every hop, NO automatic redirect (next_hop re-checks each
/// Location), per-I/O timeout, a whole-request deadline, the byte cap enforced again while the
/// body is read. Anonymous: no cookies, no automatic authentication.
#[cfg(windows)]
pub fn http_get(logical: &str, cap: u64, what: &str) -> Result<Vec<u8>, String> {
    crate::net_allowed(what)?; // #144 toggle 3: the choke point, before any client exists
    crate::http_win::get(logical, cap, what)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn http_get(logical: &str, _cap: u64, what: &str) -> Result<Vec<u8>, String> {
    crate::net_allowed(what)?; // #144 toggle 3
    check_url(logical)?;
    Err(format!("{what}: the plugin browser has no network client on this platform"))
}

/// the fetcher every function below takes, so the logic is testable offline
pub type Fetch<'a> = &'a dyn Fn(&str, u64, &str) -> Result<Vec<u8>, String>;

/* ------------------------------------------------------------- the list */

/// "owner/name", each a plain GitHub name, so it can only ever be a path prefix
pub fn valid_repo(r: &str) -> bool {
    let ok = |s: &str| {
        !s.is_empty() && s != "." && s != ".." && s.len() <= 100
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    matches!(r.split_once('/'), Some((o, n)) if ok(o) && ok(n) && !n.contains('/'))
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

/// community-plugins.json + community-plugin-stats.json -> the browser's rows
pub fn merge_list(list: &[u8], stats: Option<&[u8]>) -> Result<Vec<Value>, String> {
    let arr: Vec<Value> = serde_json::from_slice(list).map_err(|e| format!("plugin list: not a JSON array ({e})"))?;
    let stats: Value = stats.and_then(|b| serde_json::from_slice(b).ok()).unwrap_or(Value::Null);
    let mut out = Vec::with_capacity(arr.len());
    for e in &arr {
        let (id, repo) = (s(e, "id"), s(e, "repo"));
        if !plugins::valid_id(&id) || !valid_repo(&repo) {
            continue;
        }
        let st = &stats[id.as_str()];
        out.push(json!({
            "id": id, "name": s(e, "name"), "author": s(e, "author"),
            "description": s(e, "description"), "repo": repo,
            "downloads": st["downloads"].as_u64().unwrap_or(0),
            "updated": st["updated"].as_u64().unwrap_or(0),
        }));
    }
    Ok(out)
}

struct Cached {
    at: Instant,
    rows: Vec<Value>,
}
static LIST: Mutex<Option<Cached>> = Mutex::new(None);
static RELEASES: Mutex<Option<HashMap<String, (Instant, Release)>>> = Mutex::new(None);

pub fn list(fetch: Fetch, refresh: bool) -> Result<Vec<Value>, String> {
    if !refresh {
        if let Some(c) = LIST.lock().unwrap().as_ref().filter(|c| c.at.elapsed() < CACHE_FOR) {
            return Ok(c.rows.clone());
        }
    }
    let l = fetch(LIST_URL, MAX_LIST, "plugin list")?;
    // download counts are a nicety: the list works without them
    let st = fetch(STATS_URL, MAX_LIST, "download stats").map_err(|e| eprintln!("[plugin-store] {e}")).ok();
    let rows = merge_list(&l, st.as_deref())?;
    *LIST.lock().unwrap() = Some(Cached { at: Instant::now(), rows: rows.clone() });
    if refresh {
        *RELEASES.lock().unwrap() = None;
    }
    Ok(rows)
}

fn entry(fetch: Fetch, id: &str) -> Result<Value, String> {
    if !plugins::valid_id(id) {
        return Err("bad plugin id".into());
    }
    list(fetch, false)?
        .into_iter()
        .find(|r| r["id"] == id)
        .ok_or_else(|| format!("{id} is not in the community plugin list"))
}

/* ---------------------------------------------------------- the release */

#[derive(Clone, Debug)]
pub struct Release {
    pub tag: String,
    pub published: String,
    /// asset name -> (download URL, declared size)
    pub assets: HashMap<String, (String, u64)>,
}

pub fn parse_release(b: &[u8]) -> Result<Release, String> {
    let v: Value = serde_json::from_slice(b).map_err(|e| format!("release: not JSON ({e})"))?;
    let mut assets = HashMap::new();
    for a in v["assets"].as_array().into_iter().flatten() {
        let (n, u) = (s(a, "name"), s(a, "browser_download_url"));
        if matches!(n.as_str(), "main.js" | "manifest.json" | "styles.css") && !u.is_empty() {
            assets.insert(n, (u, a["size"].as_u64().unwrap_or(0)));
        }
    }
    Ok(Release { tag: s(&v, "tag_name"), published: s(&v, "published_at"), assets })
}

fn release(fetch: Fetch, repo: &str) -> Result<Release, String> {
    if let Some((at, r)) = RELEASES.lock().unwrap().as_ref().and_then(|m| m.get(repo)) {
        if at.elapsed() < CACHE_FOR {
            return Ok(r.clone());
        }
    }
    // the store version is the one the repo's default-branch manifest.json names, served by the
    // release tagged with it -- "latest" can be a pre-release under another id (calendar's 2.0.0
    // beta is "calendar-beta"). No readable HEAD manifest, or no such release: the latest release.
    let r = match head_version(fetch, repo).and_then(|v| tagged_release(fetch, repo, &v)) {
        Some(r) => r,
        None => parse_release(&fetch(&format!("https://api.github.com/repos/{repo}/releases/latest"), MAX_API_JSON, "latest release")?)?,
    };
    RELEASES.lock().unwrap().get_or_insert_with(HashMap::new).insert(repo.to_string(), (Instant::now(), r.clone()));
    Ok(r)
}

/// a version string safe to put in a release-tag URL path
fn valid_tag(v: &str) -> bool {
    !v.is_empty() && v.len() <= 64 && v.chars().all(|c| c.is_ascii_alphanumeric() || ".-+_".contains(c))
}

/// the version in the repo's default-branch manifest.json
fn head_version(fetch: Fetch, repo: &str) -> Option<String> {
    let b = fetch(&format!("https://raw.githubusercontent.com/{repo}/HEAD/manifest.json"), MAX_MANIFEST, "manifest.json").ok()?;
    let v = s(&serde_json::from_slice::<Value>(&b).ok()?, "version");
    valid_tag(&v).then_some(v)
}

/// the release tagged <v> (or v<v>), if it carries a main.js and a manifest.json
fn tagged_release(fetch: Fetch, repo: &str, v: &str) -> Option<Release> {
    [v.to_string(), format!("v{v}")].iter().find_map(|t| {
        let b = fetch(&format!("https://api.github.com/repos/{repo}/releases/tags/{t}"), MAX_API_JSON, "release").ok()?;
        parse_release(&b).ok().filter(|r| r.assets.contains_key("main.js") && r.assets.contains_key("manifest.json"))
    })
}

/// "1.10.2" > "1.9" — numeric dotted compare; a non-numeric tail is ignored
pub fn version_gt(a: &str, b: &str) -> bool {
    let p = |v: &str| -> Vec<u64> {
        v.trim().trim_start_matches('v').split('.')
            .map(|x| x.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (p(a), p(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// a downloaded manifest.json, validated against the list entry
pub fn check_manifest(bytes: &[u8], list_id: &str) -> Result<Value, String> {
    let m: Value = serde_json::from_slice(bytes).map_err(|e| format!("refused: manifest.json is not JSON ({e})"))?;
    if !m.is_object() {
        return Err("refused: manifest.json is not an object".into());
    }
    let mid = s(&m, "id");
    if mid != list_id {
        return Err(format!("refused: manifest id {mid:?} does not match the list id {list_id:?}"));
    }
    if s(&m, "version").is_empty() {
        return Err("refused: manifest.json has no version".into());
    }
    let min = s(&m, "minAppVersion");
    if !min.is_empty() && version_gt(&min, COMPAT_APP_VERSION) {
        return Err(format!("refused: needs app version {min}, this app provides the plugin API of {COMPAT_APP_VERSION}"));
    }
    Ok(m)
}

fn sha256_hex(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/* ------------------------------------------------- install / uninstall */

fn installed_manifest(root: &Path, id: &str) -> Option<Value> {
    // #250: rule 5 + the fd read (plugins::plugin_read_in)
    let b = plugins::plugin_read_in(root, id, "manifest.json", MAX_MANIFEST).ok().flatten()?;
    serde_json::from_slice::<Value>(&b).ok().filter(Value::is_object)
}

/// the sidecar, plus whether each recorded file still hashes to its record
fn audit(root: &Path, id: &str) -> Value {
    // #250: every file is read by plugins::plugin_read_in (fd walk, cap on the fd)
    let Ok(Some(b)) = plugins::plugin_read_in(root, id, SIDECAR, MAX_MANIFEST) else { return Value::Null };
    let Some(mut rec) = serde_json::from_slice::<Value>(&b).ok() else { return Value::Null };
    let mut intact = true;
    if let Some(files) = rec["files"].as_object() {
        for (name, f) in files {
            let cap = if name == "main.js" { plugins::MAX_MAIN_JS } else { plugins::MAX_STYLES.max(MAX_MANIFEST) };
            let now = plugins::plugin_read_in(root, id, name, cap).ok().flatten().map(|b| sha256_hex(&b));
            intact &= now.as_deref() == f["sha256"].as_str();
        }
    }
    rec["intact"] = json!(intact);
    rec
}

pub fn detail(fetch: Fetch, root: Option<&Path>, id: &str) -> Result<Value, String> {
    let e = entry(fetch, id)?;
    let repo = s(&e, "repo");
    let readme = fetch(&format!("https://raw.githubusercontent.com/{repo}/HEAD/README.md"), MAX_README, "README")
        .map(|b| crate::render_md(&String::from_utf8_lossy(&b), &[]))
        .unwrap_or_else(|err| format!("<p class=\"cpb-noreadme\">{}</p>", html_esc(&format!("No README: {err}"))));
    let (latest, rel_err) = match release(fetch, &repo) {
        Ok(r) => {
            // the release's own manifest.json is what Update compares against (the tag is only a label)
            let ver = r.assets.get("manifest.json")
                .and_then(|(u, _)| fetch(u, MAX_MANIFEST, "manifest.json").ok())
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .map(|m| s(&m, "version"))
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| r.tag.trim_start_matches('v').to_string());
            (json!({"version": ver, "tag": r.tag, "published": r.published}), Value::Null)
        }
        Err(err) => (Value::Null, json!(err)),
    };
    let inst = root.and_then(|r| installed_manifest(r, id));
    let iv = inst.as_ref().map(|m| s(m, "version"));
    let update = matches!((&iv, latest["version"].as_str()), (Some(i), Some(l)) if version_gt(l, i));
    Ok(json!({
        "entry": e, "readme": readme, "latest": latest, "releaseError": rel_err,
        "installed": iv, "update": update,
        "audit": root.map(|r| audit(r, id)).unwrap_or(Value::Null),
    }))
}

fn html_esc(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/* --------------------------------------------- the commit behind a release */

/// annotated tags pointing at annotated tags: at most this many hops before "unknown"
const MAX_TAG_HOPS: usize = 4;

/// the full commit sha the release tag `tag` of `repo` points to, through the GitHub API on the
/// same fetch path (allowlist, redirects, caps) as every other store request: the tag ref, then
/// annotated tag objects dereferenced until a commit. None = it could not be resolved (no such
/// ref, an API error, an odd object, too many hops): the question then says "unknown", it never
/// shows a guess.
pub fn resolve_commit(fetch: Fetch, repo: &str, tag: &str) -> Option<String> {
    if !valid_repo(repo) || !valid_tag(tag) {
        return None;
    }
    let get = |u: String, what: &str| -> Option<Value> {
        let b = fetch(&u, MAX_API_JSON, what).map_err(|e| eprintln!("[plugin-store] {repo} {tag}: commit not resolved: {e}")).ok()?;
        serde_json::from_slice::<Value>(&b).ok().map(|v| v["object"].clone())
    };
    let mut obj = get(format!("https://api.github.com/repos/{repo}/git/ref/tags/{tag}"), "tag ref")?;
    for _ in 0..MAX_TAG_HOPS {
        let sha = s(&obj, "sha");
        if !crate::plugin_pins::is_commit(&sha) {
            return None;
        }
        match s(&obj, "type").as_str() {
            "commit" => return Some(sha),
            "tag" => obj = get(format!("https://api.github.com/repos/{repo}/git/tags/{sha}"), "annotated tag")?,
            _ => return None,
        }
    }
    None
}

/* --------------------------------------- what one install would write */

/// one install / update, fetched and checked, with NOTHING written yet: what the install question
/// shows, and on Install exactly what write_offer writes and pins
#[derive(Clone, Debug)]
pub struct Offer {
    pub id: String,
    /// "name" / "author" of the manifest.json that was fetched
    pub name: String,
    pub author: String,
    /// "owner/repo" of the community list entry the install used
    pub repo: String,
    /// the release: its tag and published date
    pub tag: String,
    pub published: String,
    /// "version" of the fetched manifest.json
    pub version: String,
    /// the version installed in this vault now: Some = this is an update
    pub installed: Option<String>,
    /// the full commit the release tag points to; None = unknown
    pub commit: Option<String>,
    /// the bytes that will be written (and hashed, and pinned)
    pub files: crate::plugin_pins::Files,
    main_url: String,
    manifest_url: String,
    styles_url: Option<String>,
}

impl Offer {
    pub fn repo_url(&self) -> String {
        format!("https://github.com/{}", self.repo)
    }

    /// the pin of exactly these bytes, with where they came from (no source when the release tag
    /// is not one a pin can hold: the pin of the bytes still stands)
    pub fn pin(&self, at: u64) -> crate::plugin_pins::Pin {
        let mut p = crate::plugin_pins::pin_of(&self.files, "store", at);
        let src = crate::plugin_pins::Source { repo: self.repo.clone(), tag: self.tag.clone(), commit: self.commit.clone() };
        p.source = crate::plugin_pins::valid_source(&src).then_some(src);
        p
    }
}

/// the install question's bold first line, in the UI language
pub fn offer_head(lang: &str) -> String {
    crate::i18n::tr(lang, "store-install-head", &[])
}

/// the install question's body, in the UI language: what is installed (manifest name, id, author),
/// from where (the repository and its URL, the release tag and date, the commit or "unknown"), the
/// version change on an update, and the sha256 of each file exactly as it will be written. Values
/// that come from the network are Debug-quoted (a newline cannot fake a line of the question).
pub fn offer_text(o: &Offer, lang: &str) -> String {
    let t = |id: &str| crate::i18n::tr(lang, id, &[]);
    let mut x = String::new();
    x.push_str(&format!("{}: {:?}\n", t("store-install-plugin"), o.name));
    x.push_str(&format!("{}: {:?}\n", t("store-install-id"), o.id));
    x.push_str(&format!("{}: {:?}\n", t("store-install-author"), o.author));
    x.push_str(&format!("{}: {}  {}\n", t("store-install-repo"), o.repo, o.repo_url()));
    x.push_str(&format!("{}: {:?} ({} {:?})\n", t("store-install-release"), o.tag, t("store-install-published"), o.published));
    match &o.installed {
        Some(old) => x.push_str(&format!("{}: {old:?} -> {:?}\n", t("store-install-update"), o.version)),
        None => x.push_str(&format!("{}: {:?}\n", t("store-install-version"), o.version)),
    }
    match &o.commit {
        Some(c) => x.push_str(&format!("{}: {c}\n", t("store-install-commit"))),
        None => x.push_str(&format!("{}: {} ({})\n", t("store-install-commit"), t("store-install-unknown"), t("store-install-unknown-why"))),
    }
    x.push_str(&format!("\n{}\n", t("store-install-files")));
    x.push_str(&format!("    main.js        {}\n", sha256_hex(&o.files.main)));
    x.push_str(&format!("    manifest.json  {}\n", sha256_hex(&o.files.manifest)));
    x.push_str(&format!("    styles.css     {}\n", o.files.styles.as_deref().map(sha256_hex).unwrap_or_else(|| t("store-install-none"))));
    x.push_str(&format!("\n{}\n\n{}", t("store-install-honesty"), t("store-install-effect")));
    x
}

/* --------------------------------------------- one install question at a time */

/// after a Cancel, further installs are refused this long (nothing fetched, nothing asked): a page
/// calling store_install in a loop cannot put the question back in front of the user at once
pub const COOLDOWN: Duration = Duration::from_secs(3);

/// one install / update question at a time per process, and COOLDOWN after a Cancel
pub struct Gate {
    busy: std::sync::atomic::AtomicBool,
    last_no: Mutex<Option<Instant>>,
}

/// held from the request to the end of its write (or Cancel); dropping it frees the gate
pub struct GateGuard<'a>(&'a Gate);

impl Drop for GateGuard<'_> {
    fn drop(&mut self) {
        self.0.busy.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Gate {
    pub const fn new() -> Self {
        Gate { busy: std::sync::atomic::AtomicBool::new(false), last_no: Mutex::new(None) }
    }

    /// a place for one install, or EBUSY at once: another install is in progress (its question may
    /// be open), or the last one was cancelled less than COOLDOWN ago
    pub fn enter(&self, now: Instant) -> Result<GateGuard<'_>, String> {
        if let Some(t) = *self.last_no.lock().unwrap_or_else(|e| e.into_inner()) {
            if now.saturating_duration_since(t) < COOLDOWN {
                return Err(format!("EBUSY: a plugin install was just cancelled; refused for {}s, nothing asked", COOLDOWN.as_secs()));
            }
        }
        if self.busy.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return Err("EBUSY: a plugin install or update is already in progress; refused, nothing asked".into());
        }
        Ok(GateGuard(self))
    }

    /// the question was answered Cancel (or not at all) at `now`
    pub fn cancelled(&self, now: Instant) {
        *self.last_no.lock().unwrap_or_else(|e| e.into_inner()) = Some(now);
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

static STORE_GATE: Gate = Gate::new();

/* -------------------------------------------------------------- install */

/// THE store install / update: fetch and check everything (prepare), then ask the user the question
/// that shows exactly that offer, and ONLY on Install write the files and hand their pin to
/// `pin_set` (store_install: cfgstore Op::PluginPinSet). Cancel, or no answer, = Ok(None): nothing
/// written, nothing pinned; on an update the installed files and their pin stay as they were.
pub fn install_consented(
    fetch: Fetch,
    root: &Path,
    id: &str,
    ask: &mut dyn FnMut(&Offer) -> bool,
    pin_set: &dyn Fn(&str, crate::plugin_pins::Pin),
) -> Result<Option<Value>, String> {
    let o = prepare(fetch, Some(root), id)?;
    if !ask(&o) {
        eprintln!("[plugin-store] {id}: not installed (cancelled), nothing written");
        return Ok(None);
    }
    let (rec, pin) = write_offer(root, &o)?;
    pin_set(id, pin);
    Ok(Some(rec))
}

/// install or update <id> without a question: tests only (every install the app makes is asked,
/// install_consented)
#[cfg(test)]
pub fn install(fetch: Fetch, root: &Path, id: &str) -> Result<Value, String> {
    install_pinned(fetch, root, id).map(|(rec, _)| rec)
}

/// #251: install / update and the pin of exactly the bytes fetched and written; tests only
#[cfg(test)]
pub fn install_pinned(fetch: Fetch, root: &Path, id: &str) -> Result<(Value, crate::plugin_pins::Pin), String> {
    write_offer(root, &prepare(fetch, Some(root), id)?)
}

/// <id>'s store release (see release()) fetched and checked, nothing written: every asset URL
/// passed the allowlist, the manifest matches the list id, main.js has its declared size
pub fn prepare(fetch: Fetch, root: Option<&Path>, id: &str) -> Result<Offer, String> {
    let e = entry(fetch, id)?;
    let repo = s(&e, "repo");
    let r = release(fetch, &repo)?;
    let need = |n: &str| r.assets.get(n).cloned().ok_or_else(|| format!("refused: the latest release of {repo} has no {n}"));
    let (main_u, main_n) = need("main.js")?;
    let (man_u, _) = need("manifest.json")?;
    let css = r.assets.get("styles.css").cloned();
    // every URL first, before a single byte is fetched
    for u in [&main_u, &man_u].into_iter().chain(css.as_ref().map(|c| &c.0)) {
        check_url(u)?;
    }
    if main_n > plugins::MAX_MAIN_JS {
        return Err(format!("refused: main.js is {main_n} bytes, over the {}-byte cap", plugins::MAX_MAIN_JS));
    }
    let man = fetch(&man_u, MAX_MANIFEST, "manifest.json")?;
    let m = check_manifest(&man, id)?;
    let main = fetch(&main_u, plugins::MAX_MAIN_JS, "main.js")?;
    // 07-F2: the release API declared main.js's size; a body of any other length is a
    // truncated (or swapped) download and is never written or pinned. 0 = no size given.
    if main_n != 0 && main.len() as u64 != main_n {
        return Err(format!("refused: main.js is {} bytes, the release says {main_n}", main.len()));
    }
    let styles = match &css {
        Some((u, _)) => Some(fetch(u, plugins::MAX_STYLES, "styles.css")?),
        None => None,
    };
    let commit = resolve_commit(fetch, &repo, &r.tag);
    let installed = root.and_then(|r| installed_manifest(r, id)).map(|m| s(&m, "version"));
    Ok(Offer {
        id: id.to_string(),
        name: s(&m, "name"),
        author: s(&m, "author"),
        tag: r.tag.clone(),
        published: r.published.clone(),
        version: s(&m, "version"),
        installed,
        commit,
        files: crate::plugin_pins::Files { main, manifest: man, styles },
        main_url: main_u,
        manifest_url: man_u,
        styles_url: css.map(|c| c.0),
        repo,
    })
}

/// write what the user was asked about: main.js, manifest.json and styles.css (or remove an old
/// styles.css the release dropped) into <vault>/.obsidian/plugins/<id>/, plus the sidecar record.
/// Answers that record and the pin of exactly the bytes written (#251: the caller writes the pin
/// outside the vault, cfgstore Op::PluginPinSet; the sidecar in the vault is a record only).
pub fn write_offer(root: &Path, o: &Offer) -> Result<(Value, crate::plugin_pins::Pin), String> {
    let id = o.id.as_str();
    let rel = Path::new(".obsidian").join("plugins").join(id);
    crate::vaultfs::mkdir_p(root, &rel).map_err(|e| format!("{id}: create plugin folder: {e}"))?;
    plugins::plugin_dir_in(root, id).ok_or("refused: plugin folder is not confined to the vault")?;
    let mut files = serde_json::Map::new();
    let mut put = |name: &str, b: &[u8], url: &str| -> Result<(), String> {
        crate::vaultfs::write_atomic(root, &rel.join(name), b).map_err(|e| format!("{id}/{name}: {e}"))?;
        files.insert(name.into(), json!({"sha256": sha256_hex(b), "bytes": b.len(), "url": url}));
        Ok(())
    };
    put("manifest.json", &o.files.manifest, &o.manifest_url)?;
    put("main.js", &o.files.main, &o.main_url)?;
    match (&o.files.styles, &o.styles_url) {
        (Some(b), Some(u)) => put("styles.css", b, u)?,
        _ => {
            // an update whose release dropped styles.css must not keep the old one
            if let Ok(Some(p)) = plugins::plugin_file_in(root, id, "styles.css", u64::MAX) {
                fs::remove_file(p).map_err(|e| format!("{id}/styles.css: {e}"))?;
            }
        }
    }
    let at = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let rec = json!({
        "by": "opensidian plugin browser", "id": id, "repo": o.repo, "version": o.version,
        "tag": o.tag, "commit": o.commit, "installedAt": at, "files": files,
    });
    let body = serde_json::to_string_pretty(&rec).map_err(|e| e.to_string())?;
    crate::vaultfs::write_atomic(root, &rel.join(SIDECAR), body.as_bytes()).map_err(|e| format!("{id}/{SIDECAR}: {e}"))?;
    eprintln!("[plugin-store] installed {id} {} from {} {} (commit {})", o.version, o.repo, o.tag, o.commit.as_deref().unwrap_or("unknown"));
    Ok((rec, o.pin(at)))
}

/// remove <id>: off the enabled list first, then its (confined) folder
pub fn uninstall(root: &Path, id: &str) -> Result<(), String> {
    let dir = plugins::plugin_dir_in(root, id).ok_or_else(|| format!("{id}: not installed, or its folder is not confined"))?;
    plugins::set_enabled(root, id, false)?;
    fs::remove_dir_all(&dir).map_err(|e| format!("{id}: remove: {e}"))?;
    eprintln!("[plugin-store] uninstalled {id}");
    Ok(())
}

/// #288 review (fail closed): forget this vault's pin of <id> FIRST, then remove the folder. A
/// pin that could not be forgotten refuses the uninstall: otherwise the pin (the user's
/// acknowledgement of exactly these bytes) would outlive the folder, and an identical copy put
/// back later would load without being asked again. `vault` = the folder identity (None = no
/// pin can exist for this vault, nothing to forget).
pub fn uninstall_forgetting(
    root: &Path,
    id: &str,
    vault: Option<String>,
    forget: &dyn Fn(String, &str) -> Result<(), String>,
) -> Result<(), String> {
    plugins::plugin_dir_in(root, id).ok_or_else(|| format!("{id}: not installed, or its folder is not confined"))?;
    if let Some(vault) = vault {
        forget(vault, id).map_err(|e| format!("{id}: not uninstalled: its pin could not be forgotten: {e}"))?;
    }
    uninstall(root, id)
}

/* ------------------------------------------------------------- commands
   async + spawn_blocking: a fetch never runs on the main (GTK) thread. */

fn live(u: &str, cap: u64, what: &str) -> Result<Vec<u8>, String> {
    http_get(u, cap, what)
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| format!("plugin store: {e}"))?
}

#[tauri::command]
pub async fn store_list(refresh: Option<bool>) -> Result<Vec<Value>, String> {
    blocking(move || list(&live, refresh.unwrap_or(false))).await
}

#[tauri::command]
pub(crate) async fn store_detail(v: tauri::State<'_, crate::Vault>, id: String) -> Result<Value, String> {
    let root = crate::cur_vault(&v);
    blocking(move || detail(&live, root.as_deref(), &id)).await
}

#[tauri::command]
pub(crate) async fn store_install(win: tauri::Window, v: tauri::State<'_, crate::Vault>, id: String) -> Result<Value, String> {
    let root = crate::cur_vault(&v).ok_or("no vault open")?;
    // one install at a time, and a pause after a Cancel: refused before anything is fetched or asked
    let gate = STORE_GATE.enter(Instant::now())?;
    // the place in the native question queue (bounded, consent::MAX_IN_FLIGHT) before any fetch
    let slot = crate::consent::admit()?;
    let lang = crate::ui_lang();
    blocking(move || {
        let _gate = gate;
        let mut slot = Some(slot);
        let mut cancelled = false;
        // install and update alike: the native question (Cancel is the default; page script cannot
        // answer it) shows what was fetched; only Install writes the files and then their pin
        let done = install_consented(
            &live,
            &root,
            &id,
            &mut |o: &Offer| {
                let Some(slot) = slot.take() else { return false };
                let q = crate::consent::store_install_question(offer_head(lang), offer_text(o, lang));
                let yes = crate::consent::ask_now(slot, &win, crate::consent::Kind::StoreInstall, q);
                cancelled = !yes;
                yes
            },
            // #251: the user installed / updated THIS release: pin its bytes for this vault folder
            // (no folder identity = no pin: such a vault is never trusted, nothing would load)
            &|plugin: &str, pin: crate::plugin_pins::Pin| match plugins::trust_key(&root).id {
                Some(vault) => crate::cfg_update(&[crate::cfgstore::Op::PluginPinSet { vault, plugin: plugin.to_string(), pin }]),
                None => eprintln!("[plugin-store] {plugin}: not pinned: {}", crate::plugin_pins::NO_IDENTITY),
            },
        )?;
        if cancelled {
            STORE_GATE.cancelled(Instant::now());
        }
        done.ok_or_else(|| format!("cancelled: {id} was not installed, nothing written"))
    })
    .await
}

#[tauri::command]
pub(crate) async fn store_uninstall(v: tauri::State<'_, crate::Vault>, id: String) -> Result<(), String> {
    let root = crate::cur_vault(&v).ok_or("no vault open")?;
    crate::span_timed!("store_uninstall", blocking(move || {
        // #251: a later folder of the same id is new again; #288 review: the pin goes first,
        // and a pin that cannot be forgotten keeps the plugin installed (fail closed)
        let vault = plugins::trust_key(&root).id;
        uninstall_forgetting(&root, &id, vault, &|vault: String, plugin: &str| {
            crate::cfg_try_update(&[crate::cfgstore::Op::PluginPinDrop { vault, plugin: plugin.to_string() }])
        })
    }).await)
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse_head_reads_status_location_and_length() {
        let h = b"HTTP/2 302 \r\nlocation: https://release-assets.githubusercontent.com/x?y=1\r\ncontent-length: 0\r\n\r\n";
        assert_eq!(parse_head(h), Some((302, Some("https://release-assets.githubusercontent.com/x?y=1".into()), Some(0))));
        let h = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 42\r\n\r\n";
        assert_eq!(parse_head(h), Some((200, None, Some(42))));
        assert_eq!(parse_head(b"HTTP/1.1 404 Not Found\r\n\r\n"), Some((404, None, None)));
        assert_eq!(parse_head(b"garbage\r\n\r\n"), None);
        assert_eq!(parse_head(b""), None);
    }

    use super::*;
    use std::path::PathBuf;

    #[test]
    fn allowlist_is_exact_and_https_only() {
        for ok in ["https://github.com/a/b/releases/download/1/main.js", "https://api.github.com/repos/a/b/releases/latest",
                   "https://raw.githubusercontent.com/a/b/HEAD/README.md", "https://objects.githubusercontent.com/x",
                   "https://release-assets.githubusercontent.com/x", "https://GitHub.com/a"] {
            assert!(check_url(ok).is_ok(), "{ok}");
        }
        for bad in ["http://github.com/a", "https://evil.example.net/main.js", "https://github.com.evil.net/a",
                    "https://evilgithub.com/a", "https://user:pw@github.com/a", "https://github.com:8443/a",
                    "https://140.82.112.3/a", "file:///etc/passwd", "ftp://github.com/a", "notaurl", "https://gist.github.com/a"] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
        assert!(check_url("https://evil.example.net/main.js").unwrap_err().contains("not on the plugin store allowlist"));
    }

    #[test]
    fn redirects_are_rechecked() {
        let cur = check_url("https://github.com/o/r/releases/download/1/main.js").unwrap();
        assert!(next_hop(&cur, "https://release-assets.githubusercontent.com/abc", None).is_ok());
        assert!(next_hop(&cur, "/o/r/other", None).unwrap().as_str().starts_with("https://github.com/o/r/other"));
        assert!(next_hop(&cur, "https://evil.example.net/x", None).is_err());
        assert!(next_hop(&cur, "http://github.com/x", None).is_err());
        let b = parse_mirror("http://127.0.0.1:18267").unwrap();
        assert_eq!(next_hop(&cur, "http://127.0.0.1:18267/objects.githubusercontent.com/z", Some(&b)).unwrap().as_str(),
                   "https://objects.githubusercontent.com/z");
        assert!(next_hop(&cur, "http://127.0.0.1:18267/evil.example.net/z", Some(&b)).is_err());
        assert_eq!(wire_url(&cur, Some(&b)), "http://127.0.0.1:18267/github.com/o/r/releases/download/1/main.js");
        assert_eq!(wire_url(&cur, None), cur.as_str());
    }

    #[test]
    fn mirror_must_be_loopback() {
        assert!(parse_mirror("http://127.0.0.1:1/").is_some());
        assert!(parse_mirror("http://localhost:1").is_some());
        assert!(parse_mirror("http://[::1]:1").is_some());
        assert!(parse_mirror("http://10.0.0.1:1").is_none());
        assert!(parse_mirror("https://example.com").is_none());
        assert!(parse_mirror("file:///tmp").is_none());
    }

    #[test]
    fn repos_and_versions() {
        assert!(valid_repo("blacksmithgu/obsidian-dataview"));
        for bad in ["a", "a/b/c", "../b", "a/..", "a/b?x", "a /b", "/b", "a/"] {
            assert!(!valid_repo(bad), "{bad}");
        }
        assert!(version_gt("1.10.0", "1.9.9"));
        assert!(version_gt("v2.0", "1.99"));
        assert!(!version_gt("1.0.0", "1.0"));
        assert!(!version_gt("0.13.11", COMPAT_APP_VERSION));
        assert!(!version_gt("1.13.0", COMPAT_APP_VERSION));
        assert!(!version_gt("1.14.4", COMPAT_APP_VERSION));
        assert!(version_gt("1.14.5", COMPAT_APP_VERSION));
        assert!(version_gt("1.15.0", COMPAT_APP_VERSION));
    }

    #[test]
    fn compat_version_matches_the_js_api() {
        assert_eq!(COMPAT_APP_VERSION, "1.14.4");
        let js = include_str!("../../ui/plugins/api-core.js");
        assert!(js.contains(&format!("const API_VERSION = \"{COMPAT_APP_VERSION}\";")), "api-core.js API_VERSION drifted from COMPAT_APP_VERSION");
        let nd = include_str!("../../ui/plugins/node-desktop.js");
        assert!(nd.contains(&format!("const appVersion = () => \"{COMPAT_APP_VERSION}\";")), "node-desktop.js appVersion drifted from COMPAT_APP_VERSION");
    }

    /* t2r-dv (#296), checked on the shipped source: a blob: worker started at load on a trusted
       vault's no-eval page decides the reload synchronously (no later violation task), only while
       evalWanted (a restricted vault keeps its native Worker), still builds the page's own refused
       Worker (no grant), and enable() does not report such a plugin loaded. */
    #[test]
    fn blob_worker_reload_is_decided_at_construction_and_holds_loaded() {
        let ld = include_str!("../../ui/plugins/loader.js");
        let ow = &ld[ld.find("function OsWorker(url, opts) {").expect("OsWorker")..];
        let ow = &ow[..ow.find("\n  }\n").expect("OsWorker end")];
        assert!(ow.contains("if (evalWanted && /^blob:/i.test(String(url))) cspReloadNow();"), "{ow}");
        assert!(ow.contains("return new PageWorker(url, opts);"), "the page's own Worker, nothing granted: {ow}");
        assert!(!ow.contains("contentWindow") && !ld.contains("__os_worker_frame"), "no worker from another realm");
        let cc = &ld[ld.find("function cspCheck(s) {").expect("cspCheck")..];
        let cc = &cc[..cc.find("\n  }\n").expect("cspCheck end")];
        let ew = cc.find("evalWanted = trusted && !s.pageEval;").expect("evalWanted");
        let sw = cc.find("workerSwap(evalWanted);").expect("workerSwap follows evalWanted");
        assert!(ew < sw, "{cc}");
        assert!(ld.contains("cspReloading: () => cspReload,"));
        let js = include_str!("../../ui/plugins/api-core.js");
        let en = &js[js.find("async function enable(id)").expect("enable")..];
        let en = &en[..en.find("\n    }\n").expect("enable end")];
        let ld_ = en.find("await rec.plugin.load();").expect("load");
        let hold = en.find("host.cspReloading()").expect("enable asks cspReloading");
        let ok = en.find("host.status.set(id, { state: \"loaded\" });").expect("loaded");
        assert!(ld_ < hold && hold < ok, "load, then the reload check, then loaded");
        assert!(en[hold..ok].contains("{ state: \"loading\" }"), "a reloading page keeps the plugin loading");
    }

    /* #288 review (CodeAnt nitpicks api-core.js:677 and :770), checked on the shipped source:
       (1) enable() does not swallow the styles answer: a pin refusal stops the load (teardown);
       (2) saveEnabled() does not ask a second time for the id refresh() just asked about. */
    #[test]
    fn api_core_styles_refusal_stops_the_load_and_cancel_is_not_asked_twice() {
        let js = include_str!("../../ui/plugins/api-core.js");
        let en = &js[js.find("async function enable(id)").expect("enable")..];
        let en = &en[..en.find("\n    }\n").expect("enable end")];
        let st = en.find("be.io(id, \"styles\")").expect("enable reads the styles");
        assert!(!en[st..].starts_with("be.io(id, \"styles\").catch"), "the styles refusal is swallowed");
        let tr = st + en[st..].find("} catch (e) {").expect("the catch after the styles read");
        assert!(en[tr..].contains("teardown(id)"), "a styles error must reach the teardown");
        let se = &js[js.find("async function saveEnabled(id, on)").expect("saveEnabled")..];
        let se = &se[..se.find("\n    }\n").expect("saveEnabled end")];
        let snap = se.find("const asked = askedOnce;").expect("askedOnce read before refresh()");
        let rf = se.find("await refresh();").expect("refresh");
        let al = se.find("await allow([id])").expect("allow");
        assert!(snap < rf && rf < al, "order: snapshot, refresh, allow");
        assert!(se[..al].contains("!(askedOnce && !asked)"), "allow([id]) must be skipped when refresh() just asked");
    }

    /// the body of `async function <name>(` in js, up to the next line that closes it at the same indent
    fn js_fn<'a>(js: &'a str, name: &str) -> &'a str {
        let head = format!("async function {name}(");
        let at = js.find(&head).unwrap_or_else(|| panic!("{name} not found"));
        let line0 = js[..at].rfind('\n').map_or(0, |n| n + 1);
        let indent = &js[line0..at];
        let close = format!("\n{indent}}}\n");
        let end = js[at..].find(&close).unwrap_or_else(|| panic!("{name}: no closing brace")) + at;
        &js[at..end]
    }
    fn pos(body: &str, needle: &str) -> usize {
        body.find(needle).unwrap_or_else(|| panic!("missing {needle:?}"))
    }

    /// #277: stock's startup order. The restored layout's showing plugin views are built only after
    /// every enabled plugin's onload (never inside it), with layoutReady false while plugins load,
    /// and layout-ready fires after those views exist.
    #[test]
    fn boot_builds_restored_views_after_plugin_onloads_then_layout_ready() {
        let js = include_str!("../../ui/plugins/api-core.js");
        let b = js_fn(js, "boot");
        let hold = pos(b, "views.holdRestore();");
        let load = pos(b, "for (const id of K.st.enabledIds) await enable(id);");
        let mount = pos(b, "await views.mountHeld();");
        let ready = pos(b, "K.st.layoutReady = true; workspace.layoutReady = true;");
        let fire = pos(b, "workspace.trigger(\"layout-ready\");");
        assert!(hold < load, "the remount hold must be on before any plugin loads");
        assert!(load < mount, "restored views are built after every plugin's onload");
        assert!(mount < ready, "layoutReady stays false until the restored views are built");
        assert!(ready < fire, "layout-ready fires once layoutReady is true");
        // negative: layoutReady is never set before the plugins load, and only once in the file
        assert!(!b[..load].contains("layoutReady = true"), "layoutReady set true before plugin onloads (#277)");
        assert_eq!(js.matches("K.st.layoutReady = true").count(), 1, "one place readies the layout");
        assert_eq!(js.matches("workspace.layoutReady = true").count(), 1);
        // fail closed: a throwing plugin load still lifts the hold and readies the layout
        let fin = pos(b, "} finally {");
        assert!(load < fin && fin < mount && mount < ready, "mountHeld + layoutReady must sit in the finally");
    }

    /// #277: views.js side of the hold. While held, registerView does not mount a showing restored tab
    /// (the plugin's onload is still running); mountHeld lifts the hold FIRST (a type registered after
    /// boot remounts at once, as before), mounts only showing restored tabs of a registered type, awaits
    /// each view's onOpen/setState, survives a throwing remount, and is a no-op without a hold.
    #[test]
    fn views_hold_restored_remount_during_startup_load() {
        let js = include_str!("../../ui/plugins/views.js");
        let add = &js[pos(js, "function addView(pid, type, factory) {")..pos(js, "function dropView(type) {")];
        assert!(add.contains("if (!holdMount) for (const g of M().groups())"), "addView must not remount while held");
        assert!(add.contains("safe(\"remount \" + type, () => loadActive(g))"), "post-boot registerView still remounts a showing tab");
        assert!(js.contains("let holdMount = false;"), "no hold unless boot asks for it");
        let m = js_fn(js, "mountHeld");
        let early = pos(m, "if (!holdMount) return 0;");
        let lift = pos(m, "holdMount = false;");
        let each = pos(m, "for (const g of M().groups())");
        assert!(early < lift && lift < each, "the hold is lifted before any remount");
        assert!(m.contains("t.kind === \"unk\" && types.has(t.utype)"), "only showing restored tabs of a registered type mount");
        let la = pos(m, "try { await loadActive(g); } catch (e)");
        assert!(m[la..].contains("continue;"), "a throwing remount must not stop the next group");
        assert!(m.contains("await r.opened;"), "layout-ready waits for the view's onOpen + setState");
        let host = &js[pos(js, "const host = {")..];
        assert!(host[..200].contains("holdRestore, mountHeld"), "views host exports the hold");
    }

    /// #277 review (CodeAnt, api-core.js:768 / views.js:882): the hold covers EVERY way a restored
    /// view gets built, not only addView's remount. A click on a background restored tab while the
    /// plugins still load (switchTab -> loadActive -> PV.mount) must not build a view of a type
    /// registered in that load (it would run inside the plugin's half-done onload): the pane stays
    /// blank and mountHeld builds the then-showing tab once every onload is done.
    #[test]
    fn views_hold_defers_a_tab_shown_during_startup_load() {
        let js = include_str!("../../ui/plugins/views.js");
        let mount = &js[pos(js, "mount(g, t) {")..pos(js, "hide(g, t) {")];
        let defer = pos(mount, "if (!r && holdMount && heldTypes.has(t.utype)) return true;");
        let build = pos(mount, "r = makeView(t, t.utype");
        assert!(defer < build, "PV.mount must defer before it builds a view while held");
        let add = &js[pos(js, "function addView(pid, type, factory) {")..pos(js, "function dropView(type) {")];
        assert!(add.contains("if (holdMount) heldTypes.add(type);"), "a type registered while held is deferred");
        let m = js_fn(js, "mountHeld");
        let lift = pos(m, "holdMount = false;");
        assert!(lift < pos(m, "heldTypes.clear();") && pos(m, "heldTypes.clear();") < pos(m, "for (const g of M().groups())"),
            "the deferral ends with the hold, before the held views are built");
        // a type registered after boot is never deferred: heldTypes only grows under the hold
        assert_eq!(js.matches("heldTypes.add(").count(), 1);
    }

    /// #277 review (CodeAnt, views.js:903 + nitpick api-core.js:772): mountHeld awaits each restored
    /// view's onOpen/setState BEFORE layoutReady. A view whose onOpen awaits workspace.onLayoutReady
    /// (queued until layout-ready) would hang boot forever. The wait is bounded (one deadline for all
    /// groups) and ends at once when anything queues an onLayoutReady callback during it; boot then
    /// readies the layout and the queued callback runs, so that onOpen completes.
    #[test]
    fn mount_held_wait_cannot_deadlock_layout_ready() {
        let js = include_str!("../../ui/plugins/views.js");
        let m = js_fn(js, "mountHeld");
        assert!(m.contains("const until = Date.now() + HOLD_OPEN_MS;"), "one deadline for the whole wait");
        assert!(js.contains("HOLD_OPEN_MS = 10000"), "bounded at 10 s");
        let race = pos(m, "await Promise.race([");
        assert!(m[race..].contains("setTimeout("), "the onOpen wait races a timer");
        assert!(m[race..].contains("lrWake"), "the onOpen wait also ends when an onLayoutReady callback is queued");
        assert!(!m.contains("try { await r.opened; } catch (_) {} n++;"), "no unbounded await of onOpen before layout-ready");
        // the wake: onLayoutReady's not-yet-ready branch kicks the wait before it queues on layout-ready
        let olr = &js[pos(js, "onLayoutReady(cb) {")..];
        let olr = &olr[..olr.find('\n').unwrap()];
        assert!(pos(olr, "views.lrKick()") < pos(olr, "this.on(\"layout-ready\", cb)"), "onLayoutReady while not ready wakes mountHeld's wait");
        let host = &js[pos(js, "const host = {")..];
        assert!(host[..200].contains("holdRestore, mountHeld, lrKick"), "views host exports the wake");
        // fail closed: whatever the wait does, boot still readies the layout afterwards (finally, checked in the boot test)
        assert!(m[pos(m, "for (const g of M().groups())")..].contains("continue;"));
    }

    /// #277: a note leaf switched (no active) to a view of its own file replaces the note tab, as stock
    /// (one tab): the leftover note tab was restored as a markdown leaf next start, converted again by
    /// Excalidraw, and the board on screen was a stale detached view stuck on "waiting". Data safety:
    /// never a pinned note, a shown one only saved + still clean after the last await, a hidden one only
    /// if never loaded; a view of another file (or a non-note tab) keeps the note as before.
    #[test]
    fn views_own_file_conversion_replaces_note_tab() {
        let js = include_str!("../../ui/plugins/views.js");
        let o = js_fn(js, "openTyped");
        // the note's file is read while the leaf is still the note tab (bindLeaf rebinds it to the new tab)
        let nf = pos(o, "if (t0 && !t0.kind) try { const ls = d.leafState(leaf); if (ls && ls.type === \"markdown\" && ls.state && typeof ls.state.file === \"string\") noteFile0 = ls.state.file; } catch (_) {}");
        let bind = pos(o, "if (t0 || leaf._nt || split || !g.tabs.length) bindLeaf(leaf, t);");
        assert!(nf < bind, "noteFile0 must be read before bindLeaf");
        let br = &o[pos(o, "else if (t0 && !active && !leaf._nt) {")..pos(o, "else await openTabView(g, t, at, true);")];
        let own = pos(br, "const own = !t0.kind && !t0.pinned && !!state && typeof state.file === \"string\" && !!state.file && noteFile0 === state.file;");
        assert!(!br.contains("d.leafState(leaf)"), "the branch runs after bindLeaf: the leaf no longer reads the note");
        let saved = pos(br, "const saved = own && was ? await noteSaved(g, t0) : false;");
        let flush = pos(br, "if (was && typeof flushSave === \"function\") try { await flushSave(g); } catch (_) {}");
        let guard = pos(br, "const drop = own && !t0.pinned && (was");
        assert!(br.contains("? saved && activeTab(g) === t0 && !(typeof bufDirty === \"function\" && bufDirty(g))"), "a shown note goes only saved and clean");
        assert!(br.contains(": t0.base === undefined && activeTab(g) !== t0);"), "a hidden note goes only if never loaded");
        let ins = pos(br, "g.tabs.push(t);");
        let close = pos(br, "if (drop) { const j = g.tabs.indexOf(t0); if (j >= 0 && typeof closeTab === \"function\") await closeTab(g, j, \"plugin-detach\", \"plugin\", true); }");
        assert!(own < saved && saved < flush && flush < guard && guard < ins && ins < close, "guard after the last await, before the switch; close last");
        assert!(!br[guard..ins].contains("await"), "nothing awaits between the dirty guard and the switch");
        assert_eq!(br.matches("closeTab(").count(), 1, "the note tab is closed only through the guarded drop");
    }

    /// #277: setViewState({type:"empty"}) on a plugin-view tab replaces its view with the empty view, as
    /// stock. Excalidraw rebuilds a drawing restored before layout-ready with setViewState empty ->
    /// excalidraw; ignoring "empty" kept the "waiting for Obsidian" view and the board never painted.
    #[test]
    fn views_set_view_state_empty_closes_plugin_view() {
        let js = include_str!("../../ui/plugins/views.js");
        let svs_at = pos(js, "async setViewState(vs, eState) {");
        let svs = &js[svs_at..svs_at + pos(&js[svs_at..], "\n        }\n")];
        let typed = pos(svs, "if (type && types.has(type)) return openTyped(");
        let empty = pos(svs, "if (type === \"empty\" && !this._side && this._t && this._t.kind === \"unk\") return emptyTab(this);");
        let side = pos(svs, "if (this._side && (type === \"empty\" || !type)) return;");
        assert!(typed < empty && empty < side, "a registered type opens first; side leaves keep their no-op");
        let e = js_fn(js, "emptyTab");
        let close = pos(e, "const r = recs.get(t); if (r) closeRec(r);");
        let ut = pos(e, "t.utype = \"empty\";");
        assert!(close < ut, "the old view is closed before the tab turns empty");
        assert!(e.contains("state: { type: \"empty\", state: {}"), "the persisted leaf is stock's empty leaf");
        assert!(!e.contains("closeTab"), "the leaf keeps its tab");
        // the next setViewState of a plugin type then builds a fresh view (no rec -> makeView, onOpen, setState)
        let o = js_fn(js, "openTyped");
        assert!(o.contains("if (r && r.type === type && !inst) {"), "same type re-sets state only while a view exists");
    }

    #[test]
    fn list_merges_stats_and_drops_bad_rows() {
        let l = br#"[{"id":"a-plug","name":"A","author":"x","description":"d","repo":"o/a"},
                     {"id":"../evil","name":"E","author":"x","description":"d","repo":"o/e"},
                     {"id":"b","name":"B","author":"y","description":"d","repo":"o/b/../../c"}]"#;
        let st = br#"{"a-plug":{"downloads":42,"updated":1700000000000,"1.0.0":40}}"#;
        let rows = merge_list(l, Some(st)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["downloads"], 42);
        assert_eq!(rows[0]["updated"], 1700000000000u64);
        assert_eq!(merge_list(l, None).unwrap()[0]["downloads"], 0);
    }

    #[test]
    fn manifest_checks() {
        assert!(check_manifest(br#"{"id":"p","version":"1.0.0","minAppVersion":"0.15.0"}"#, "p").is_ok());
        let e = check_manifest(br#"{"id":"other","version":"1.0.0"}"#, "p").unwrap_err();
        assert!(e.contains("does not match the list id"), "{e}");
        // Templater-style manifest: minAppVersion 1.13.0 is within the 1.14.4 API
        assert!(check_manifest(br#"{"id":"templater-obsidian","name":"Templater","version":"2.16.0","minAppVersion":"1.13.0","isDesktopOnly":false}"#, "templater-obsidian").is_ok());
        assert!(check_manifest(br#"{"id":"p","version":"1","minAppVersion":"9.0.0"}"#, "p").unwrap_err().contains("needs app version"));
        assert!(check_manifest(br#"{"id":"p"}"#, "p").is_err());
        assert!(check_manifest(b"[]", "p").is_err());
    }

    // ---- install / uninstall against an in-memory "network" ----
    fn vault(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("opensidian-store-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        root
    }

    fn net(id: &'static str, man_id: &'static str, main_size: u64, asset_host: &'static str) -> impl Fn(&str, u64, &str) -> Result<Vec<u8>, String> {
        move |u: &str, cap: u64, what: &str| {
            check_url(u)?;
            let body: Vec<u8> = if u.ends_with("community-plugins.json") {
                format!(r#"[{{"id":"{id}","name":"P","author":"me","description":"d","repo":"o/{id}"}}]"#).into_bytes()
            } else if u.ends_with("community-plugin-stats.json") {
                b"{}".to_vec()
            } else if u.ends_with("/releases/latest") {
                format!(r#"{{"tag_name":"1.0.0","published_at":"2026-01-01T00:00:00Z","assets":[
                    {{"name":"main.js","size":{main_size},"browser_download_url":"https://{asset_host}/o/{id}/releases/download/1.0.0/main.js"}},
                    {{"name":"manifest.json","size":50,"browser_download_url":"https://github.com/o/{id}/releases/download/1.0.0/manifest.json"}}]}}"#).into_bytes()
            } else if u.ends_with("manifest.json") {
                format!(r#"{{"id":"{man_id}","name":"P","version":"1.0.0","minAppVersion":"0.15.0"}}"#).into_bytes()
            } else if u.ends_with("main.js") {
                b"module.exports=class{};".to_vec()
            } else {
                return Err(format!("{what}: 404"));
            };
            if body.len() as u64 > cap { return Err(format!("refused: {what} too big")); }
            Ok(body)
        }
    }

    // the store caches are process-global: tests that use them take this lock
    static STORE_TEST: Mutex<()> = Mutex::new(());

    fn reset() {
        *LIST.lock().unwrap() = None;
        *RELEASES.lock().unwrap() = None;
    }

    // the caches are process-global: the install cases run in ONE test, in order
    #[test]
    fn install_update_uninstall_and_refusals() {
        let _g = STORE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let root = vault("inst");
        reset();
        let f = net("good-plug", "good-plug", 23, "github.com");
        let rec = install(&f, &root, "good-plug").unwrap();
        let dir = root.join(".obsidian/plugins/good-plug");
        assert_eq!(fs::read(dir.join("main.js")).unwrap(), b"module.exports=class{};");
        assert_eq!(rec["files"]["main.js"]["sha256"], sha256_hex(b"module.exports=class{};"));
        assert!(dir.join(SIDECAR).is_file());
        assert_eq!(audit(&root, "good-plug")["intact"], true);
        fs::write(dir.join("main.js"), "tampered").unwrap();
        assert_eq!(audit(&root, "good-plug")["intact"], false);
        // nothing is enabled by an install
        assert!(plugins::enabled_ids(&root).is_empty());
        plugins::set_enabled(&root, "good-plug", true).unwrap();
        uninstall(&root, "good-plug").unwrap();
        assert!(!dir.exists());
        assert!(plugins::enabled_ids(&root).is_empty());

        reset();
        let f = net("idm", "someone-else", 23, "github.com");
        assert!(install(&f, &root, "idm").unwrap_err().contains("does not match the list id"));
        assert!(!root.join(".obsidian/plugins/idm").exists());

        reset();
        let f = net("far", "far", 23, "evil.example.net");
        assert!(install(&f, &root, "far").unwrap_err().contains("not on the plugin store allowlist"));
        assert!(!root.join(".obsidian/plugins/far").exists());

        reset();
        let f = net("big", "big", plugins::MAX_MAIN_JS + 1, "github.com");
        assert!(install(&f, &root, "big").unwrap_err().contains("over the"));
        assert!(!root.join(".obsidian/plugins/big").exists());
        // 07-F2: a main.js shorter than the release's declared size is a truncated download
        reset();
        let f = net("short", "short", 30, "github.com");
        let e = install(&f, &root, "short").unwrap_err();
        assert!(e.contains("the release says 30"), "{e}");
        assert!(!root.join(".obsidian/plugins/short/main.js").exists());
        reset();
        let _ = fs::remove_dir_all(&root);
    }

    // a repo whose "latest" release is a beta under another id, while its HEAD manifest names
    // the store version: install + detail follow the HEAD version's tagged release
    fn beta_net(head: bool) -> impl Fn(&str, u64, &str) -> Result<Vec<u8>, String> {
        move |u: &str, _cap: u64, what: &str| {
            check_url(u)?;
            let rel = |tag: &str| format!(r#"{{"tag_name":"{tag}","published_at":"2026-01-01T00:00:00Z","assets":[
                {{"name":"main.js","size":23,"browser_download_url":"https://github.com/o/cal/releases/download/{tag}/main.js"}},
                {{"name":"manifest.json","size":50,"browser_download_url":"https://github.com/o/cal/releases/download/{tag}/manifest.json"}}]}}"#);
            let man = |id: &str, v: &str| format!(r#"{{"id":"{id}","name":"P","version":"{v}","minAppVersion":"0.15.0"}}"#);
            Ok(match u {
                _ if u.ends_with("community-plugins.json") => r#"[{"id":"cal","name":"P","author":"me","description":"d","repo":"o/cal"}]"#.into(),
                _ if u.ends_with("community-plugin-stats.json") => "{}".into(),
                "https://raw.githubusercontent.com/o/cal/HEAD/manifest.json" if head => man("cal", "1.5.10"),
                "https://api.github.com/repos/o/cal/releases/latest" => rel("2.0.0-beta"),
                "https://api.github.com/repos/o/cal/releases/tags/1.5.10" => rel("1.5.10"),
                "https://github.com/o/cal/releases/download/1.5.10/manifest.json" => man("cal", "1.5.10"),
                "https://github.com/o/cal/releases/download/2.0.0-beta/manifest.json" => man("cal-beta", "2.0.0"),
                _ if u.ends_with("/main.js") => "module.exports=class{};".into(),
                _ => return Err(format!("{what}: 404")),
            }.into_bytes())
        }
    }

    #[test]
    fn install_follows_the_head_manifest_version_not_latest() {
        let _g = STORE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let root = vault("headver");
        reset();
        let f = beta_net(true);
        let rec = install(&f, &root, "cal").unwrap();
        assert_eq!(rec["version"], "1.5.10");
        assert_eq!(rec["tag"], "1.5.10");
        assert_eq!(detail(&f, Some(&root), "cal").unwrap()["latest"]["version"], "1.5.10");
        // no HEAD manifest: the latest release, still checked against the list id
        reset();
        let f = beta_net(false);
        assert!(install(&f, &root, "cal").unwrap_err().contains("does not match the list id"));
        assert!(!valid_tag("1.0/../x") && !valid_tag("") && valid_tag("1.5.10") && valid_tag("v2.0.0-beta+1"));
        reset();
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_refuses_a_symlinked_plugin_dir() {
        let root = vault("unsym");
        let outside = root.with_extension("outside");
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"), "x").unwrap();
        fs::create_dir_all(root.join(".obsidian/plugins")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join(".obsidian/plugins/sneaky")).unwrap();
        assert!(uninstall(&root, "sneaky").is_err());
        assert!(outside.join("keep.txt").is_file());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /* #288 review (CodeAnt nitpick plugin_store.rs:710): the pin is forgotten FIRST; a pin that
       cannot be forgotten refuses the uninstall and leaves the folder, so the pin never outlives
       it. Before: the folder was removed, then the failed pin drop was only logged. */
    #[test]
    fn uninstall_refuses_when_the_pin_cannot_be_forgotten() {
        let root = vault("unpin288");
        fs::create_dir_all(root.join(".obsidian/plugins/keep-me")).unwrap();
        fs::write(root.join(".obsidian/plugins/keep-me/main.js"), "x").unwrap();
        let asked = std::cell::RefCell::new(Vec::new());
        let failing = |v: String, p: &str| -> Result<(), String> {
            asked.borrow_mut().push((v, p.to_string()));
            Err("config locked".into())
        };
        let e = uninstall_forgetting(&root, "keep-me", Some("1:2".into()), &failing).unwrap_err();
        assert!(e.contains("not uninstalled") && e.contains("config locked"), "{e}");
        assert!(root.join(".obsidian/plugins/keep-me/main.js").is_file(), "the folder stays while its pin does");
        assert_eq!(*asked.borrow(), vec![("1:2".to_string(), "keep-me".to_string())]);
        let ok = |_: String, _: &str| -> Result<(), String> { Ok(()) };
        uninstall_forgetting(&root, "keep-me", Some("1:2".into()), &ok).unwrap();
        assert!(!root.join(".obsidian/plugins/keep-me").exists(), "pin forgotten, then removed");
        let _ = fs::remove_dir_all(&root);
    }

    /* #251: a store install pins exactly the bytes it wrote; the pin (written by store_install
       outside the vault) lets that code load, and the same plugin rewritten on disk afterwards is
       refused. The sidecar in the vault is never what lets it load. */
    #[test]
    fn store_install_pins_what_it_wrote() {
        let _g = STORE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let root = vault("pin251");
        reset();
        let f = net("pin-plug", "pin-plug", 23, "github.com");
        let (rec, pin) = install_pinned(&f, &root, "pin-plug").unwrap();
        assert_eq!(pin.by, "store");
        assert_eq!(pin.version, "1.0.0");
        assert_eq!(pin.main, sha256_hex(b"module.exports=class{};"));
        assert_eq!(Some(pin.main.as_str()), rec["files"]["main.js"]["sha256"].as_str());
        assert_eq!(pin.styles, None, "the release has no styles.css");
        let mut on_disk = crate::plugin_pins::pin_of(&crate::plugin_pins::read_files(&root, "pin-plug").unwrap(), "store", pin.at);
        // where the bytes came from: this fixture's tag ref does not resolve, so no commit
        let src = crate::plugin_pins::Source { repo: "o/pin-plug".into(), tag: "1.0.0".into(), commit: None };
        assert_eq!(pin.source, Some(src));
        on_disk.source = pin.source.clone();
        assert_eq!(pin, on_disk, "the pin is of the bytes on disk");
        let mut cfg = serde_json::json!({});
        crate::plugin_pins::apply_set(&mut cfg, "7:7", "pin-plug", &pin);
        assert!(crate::plugin_pins::verify(&cfg, Some("7:7"), &root, "pin-plug").is_ok());
        // rewritten on disk, sidecar rewritten to match: refused
        let dir = root.join(".obsidian/plugins/pin-plug");
        fs::write(dir.join("main.js"), "tampered").unwrap();
        let mut side: Value = serde_json::from_slice(&fs::read(dir.join(SIDECAR)).unwrap()).unwrap();
        side["files"]["main.js"]["sha256"] = json!(sha256_hex(b"tampered"));
        fs::write(dir.join(SIDECAR), side.to_string()).unwrap();
        assert!(crate::plugin_pins::verify(&cfg, Some("7:7"), &root, "pin-plug").is_err());
        // nothing pins without an install: a refused install returns no pin
        reset();
        assert!(install_pinned(&net("bad-plug", "other-id", 23, "github.com"), &root, "bad-plug").is_err());
    }

    /* ---- the install question: what it shows, and that nothing is written or pinned without it ---- */

    const C1: &str = "1111111111111111111111111111111111111111";
    const C2: &str = "2222222222222222222222222222222222222222";
    const TAG_OBJ: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    /// a store with ONE plugin "cs" (repo own/cs-repo) at version `ver` whose main.js is `main`, with a
    /// styles.css. The tag ref: "lightweight" names commit C1, "annotated" names a tag object that
    /// names commit C2, anything else = the ref API answers 404.
    fn consent_net(ver: &'static str, main: &'static str, refs: &'static str) -> impl Fn(&str, u64, &str) -> Result<Vec<u8>, String> {
        move |u: &str, cap: u64, what: &str| {
            check_url(u)?;
            let api = "https://api.github.com/repos/own/cs-repo";
            let dl = format!("https://github.com/own/cs-repo/releases/download/{ver}");
            let body: String = if u.ends_with("community-plugins.json") {
                r#"[{"id":"cs","name":"List name","author":"list","description":"d","repo":"own/cs-repo"}]"#.into()
            } else if u.ends_with("community-plugin-stats.json") {
                "{}".into()
            } else if u == "https://raw.githubusercontent.com/own/cs-repo/HEAD/manifest.json" {
                format!(r#"{{"id":"cs","version":"{ver}"}}"#)
            } else if u == format!("{api}/releases/tags/{ver}") {
                format!(
                    r#"{{"tag_name":"{ver}","published_at":"2026-03-04T05:06:07Z","assets":[
                    {{"name":"main.js","size":{},"browser_download_url":"{dl}/main.js"}},
                    {{"name":"manifest.json","size":99,"browser_download_url":"{dl}/manifest.json"}},
                    {{"name":"styles.css","size":8,"browser_download_url":"{dl}/styles.css"}}]}}"#,
                    main.len()
                )
            } else if u == format!("{dl}/manifest.json") {
                format!(r#"{{"id":"cs","name":"Consent Sample","author":"Ann Author","version":"{ver}","minAppVersion":"0.15.0"}}"#)
            } else if u == format!("{dl}/main.js") {
                main.into()
            } else if u == format!("{dl}/styles.css") {
                ".cs{x:1}".into()
            } else if u == format!("{api}/git/ref/tags/{ver}") && refs == "lightweight" {
                format!(r#"{{"ref":"refs/tags/{ver}","object":{{"type":"commit","sha":"{C1}"}}}}"#)
            } else if u == format!("{api}/git/ref/tags/{ver}") && refs == "annotated" {
                format!(r#"{{"ref":"refs/tags/{ver}","object":{{"type":"tag","sha":"{TAG_OBJ}"}}}}"#)
            } else if u == format!("{api}/git/tags/{TAG_OBJ}") {
                format!(r#"{{"sha":"{TAG_OBJ}","tag":"{ver}","object":{{"type":"commit","sha":"{C2}"}}}}"#)
            } else {
                return Err(format!("{what}: 404"));
            };
            if body.len() as u64 > cap {
                return Err(format!("refused: {what} too big"));
            }
            Ok(body.into_bytes())
        }
    }

    /// a fetch that answers every URL with `body` (after the allowlist)
    fn answer(body: &'static str) -> impl Fn(&str, u64, &str) -> Result<Vec<u8>, String> {
        move |u: &str, _cap: u64, _what: &str| {
            check_url(u)?;
            Ok(body.as_bytes().to_vec())
        }
    }

    #[test]
    fn the_release_tag_resolves_to_its_commit_or_unknown() {
        assert_eq!(resolve_commit(&consent_net("1.0.0", "m", "lightweight"), "own/cs-repo", "1.0.0").as_deref(), Some(C1));
        assert_eq!(
            resolve_commit(&consent_net("1.0.0", "m", "annotated"), "own/cs-repo", "1.0.0").as_deref(),
            Some(C2),
            "an annotated tag is dereferenced to the commit it names, not its own object sha"
        );
        assert_eq!(resolve_commit(&consent_net("1.0.0", "m", "none"), "own/cs-repo", "1.0.0"), None, "no such ref: unknown");
        // odd answers are unknown, never a guess
        for b in [
            r#"{"object":{"type":"commit","sha":"1234"}}"#,
            r#"{"object":{"type":"commit","sha":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}}"#,
            r#"{"object":{"type":"tree","sha":"1111111111111111111111111111111111111111"}}"#,
            r#"{"object":{"sha":"1111111111111111111111111111111111111111"}}"#,
            r#"[{"object":{"type":"commit","sha":"1111111111111111111111111111111111111111"}}]"#,
            "{}",
            "not json",
        ] {
            assert_eq!(resolve_commit(&answer(b), "own/cs-repo", "1.0.0"), None, "{b}");
        }
        // a tag object naming a tag object, forever: bounded, unknown
        assert_eq!(resolve_commit(&answer(r#"{"object":{"type":"tag","sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}"#), "own/cs-repo", "1.0.0"), None);
        // a tag or repo that cannot go into a URL path is never requested
        let never = |_: &str, _: u64, _: &str| -> Result<Vec<u8>, String> { panic!("requested") };
        assert_eq!(resolve_commit(&never, "own/cs-repo", "1.0/../x"), None);
        assert_eq!(resolve_commit(&never, "own/../x", "1.0.0"), None);
        // the requests stay on the store's allowlist: an API answer redirected elsewhere is refused by the same fetch path
        let off = |u: &str, _: u64, _: &str| -> Result<Vec<u8>, String> {
            check_url(u)?;
            check_url("https://evil.example.net/x").map(|_| Vec::new())
        };
        assert_eq!(resolve_commit(&off, "own/cs-repo", "1.0.0"), None);
    }

    /* install and update ask FIRST: the question gets the fetched offer while nothing is on disk and
       nothing is pinned; Cancel leaves nothing (an update keeps the installed files and pin); Install
       writes exactly the bytes the question showed and pins them with repo, tag and commit */
    #[test]
    fn store_install_asks_before_it_writes_or_pins_and_cancel_leaves_nothing() {
        let _g = STORE_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let root = vault("consent");
        let dir = root.join(".obsidian/plugins/cs");
        reset();
        let f = consent_net("1.0.0", "module.exports=class{};", "annotated");
        let pins = std::cell::RefCell::new(Vec::<(String, crate::plugin_pins::Pin)>::new());
        let pin_set = |id: &str, p: crate::plugin_pins::Pin| pins.borrow_mut().push((id.to_string(), p));

        // Cancel: asked once, before anything was written or pinned; nothing afterwards either
        let mut asked: Vec<(Offer, bool, usize)> = Vec::new();
        let r = install_consented(&f, &root, "cs", &mut |o: &Offer| {
            asked.push((o.clone(), dir.exists(), pins.borrow().len()));
            false
        }, &pin_set)
        .unwrap();
        assert!(r.is_none(), "Cancel installs nothing");
        assert_eq!(asked.len(), 1, "one question");
        let (o, existed, pinned) = &asked[0];
        assert!(!*existed && *pinned == 0, "the question came before any write or pin");
        assert!(!dir.exists(), "Cancel left no files");
        assert!(pins.borrow().is_empty(), "Cancel left no pin");
        assert_eq!((o.id.as_str(), o.name.as_str(), o.author.as_str()), ("cs", "Consent Sample", "Ann Author"), "name / author of the fetched manifest");
        assert_eq!((o.repo.as_str(), o.repo_url().as_str()), ("own/cs-repo", "https://github.com/own/cs-repo"));
        assert_eq!((o.tag.as_str(), o.published.as_str(), o.version.as_str()), ("1.0.0", "2026-03-04T05:06:07Z", "1.0.0"));
        assert_eq!(o.commit.as_deref(), Some(C2));
        assert_eq!(o.installed, None, "a fresh install");
        assert_eq!(o.files.styles.as_deref(), Some(&b".cs{x:1}"[..]));

        // Install: the files written are the bytes the question showed; their pin records the source
        let mut seen: Option<Offer> = None;
        let rec = install_consented(&f, &root, "cs", &mut |o: &Offer| {
            assert!(!dir.exists() && pins.borrow().is_empty(), "asked before the write");
            seen = Some(o.clone());
            true
        }, &pin_set)
        .unwrap()
        .expect("installed");
        let o = seen.expect("asked");
        let disk = crate::plugin_pins::read_files(&root, "cs").unwrap();
        assert_eq!(disk, o.files, "written = what the question showed");
        assert_eq!(pins.borrow().len(), 1, "one pin, set after the answer");
        let (pid, pin) = pins.borrow()[0].clone();
        assert_eq!(pid, "cs");
        let mut want = crate::plugin_pins::pin_of(&disk, "store", pin.at);
        want.source = Some(crate::plugin_pins::Source { repo: "own/cs-repo".into(), tag: "1.0.0".into(), commit: Some(C2.into()) });
        assert_eq!(pin, want);
        assert_eq!(rec["commit"], C2);
        assert!(offer_text(&o, "en").contains(&pin.main), "the question showed the pinned main.js hash");
        let mut cfg = json!({});
        crate::plugin_pins::apply_set(&mut cfg, "7:7", "cs", &pin);
        assert!(crate::plugin_pins::verify(&cfg, Some("7:7"), &root, "cs").is_ok());
        assert_eq!(crate::plugin_pins::pin(&cfg, Some("7:7"), "cs").unwrap().unwrap().source, want.source, "the source is kept in the pin store");

        // the update path: 1.1.0 is asked as 1.0.0 -> 1.1.0 with its own commit; Cancel keeps 1.0.0 and its pin
        reset();
        let f2 = consent_net("1.1.0", "module.exports=class{v2(){}};", "lightweight");
        let mut up: Option<Offer> = None;
        let r = install_consented(&f2, &root, "cs", &mut |o: &Offer| {
            up = Some(o.clone());
            false
        }, &pin_set)
        .unwrap();
        assert!(r.is_none());
        let up = up.expect("the update was asked");
        assert_eq!((up.installed.as_deref(), up.version.as_str(), up.commit.as_deref()), (Some("1.0.0"), "1.1.0", Some(C1)));
        assert!(offer_text(&up, "en").contains("Update: \"1.0.0\" -> \"1.1.0\"\n"), "{}", offer_text(&up, "en"));
        assert_eq!(crate::plugin_pins::read_files(&root, "cs").unwrap(), o.files, "Cancel kept the installed files");
        assert_eq!(pins.borrow().len(), 1, "Cancel set no pin");
        assert!(crate::plugin_pins::verify(&cfg, Some("7:7"), &root, "cs").is_ok(), "the old pin still holds");
        // Install the update: written, then pinned
        install_consented(&f2, &root, "cs", &mut |_: &Offer| true, &pin_set).unwrap().expect("updated");
        assert_eq!(pins.borrow().len(), 2);
        assert_eq!(pins.borrow()[1].1.source.as_ref().and_then(|s| s.commit.as_deref()), Some(C1));
        assert_eq!(fs::read(dir.join("main.js")).unwrap(), b"module.exports=class{v2(){}};");
        // a refused release (manifest id mismatch) is never asked about
        reset();
        let mut asked_bad = false;
        assert!(install_consented(&net("bad-plug", "other-id", 23, "github.com"), &root, "bad-plug", &mut |_: &Offer| {
            asked_bad = true;
            true
        }, &pin_set)
        .is_err());
        assert!(!asked_bad && pins.borrow().len() == 2);
        reset();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_install_question_shows_exactly_what_is_installed_in_every_language() {
        let files = crate::plugin_pins::Files { main: b"m".to_vec(), manifest: b"{}".to_vec(), styles: Some(b"s".to_vec()) };
        let mut o = Offer {
            id: "cs".into(),
            name: "Consent\nSample".into(),
            author: "Ann".into(),
            repo: "own/cs-repo".into(),
            tag: "v1.2.0".into(),
            published: "2026-03-04T05:06:07Z".into(),
            version: "1.2.0".into(),
            installed: Some("1.1.0".into()),
            commit: Some(C1.into()),
            files,
            main_url: String::new(),
            manifest_url: String::new(),
            styles_url: None,
        };
        let (hm, hj, hs) = (sha256_hex(b"m"), sha256_hex(b"{}"), sha256_hex(b"s"));
        for (lang, _, _) in crate::i18n::LANGS {
            let t = offer_text(&o, lang);
            let wants = [
                "\"Consent\\nSample\"", "\"cs\"", "\"Ann\"", "own/cs-repo", "https://github.com/own/cs-repo", "\"v1.2.0\"",
                "\"2026-03-04T05:06:07Z\"", "\"1.1.0\" -> \"1.2.0\"", C1, hm.as_str(), hj.as_str(), hs.as_str(),
            ];
            for want in wants {
                assert!(t.contains(want), "{lang}: {want} missing in {t}");
            }
            assert!(!t.contains("Consent\nSample"), "{lang}: a raw newline from the network");
            for id in ["store-install-plugin", "store-install-repo", "store-install-release", "store-install-update", "store-install-commit", "store-install-files", "store-install-honesty", "store-install-effect"] {
                let label = crate::i18n::tr(lang, id, &[]);
                assert_ne!(label, id, "{lang}: {id} has no text");
                assert!(t.contains(&label), "{lang}: {id}");
            }
            let head = offer_head(lang);
            assert!(!head.is_empty() && head != "store-install-head", "{lang}");
        }
        let en = offer_text(&o, "en");
        assert!(en.contains(&format!("Commit: {C1}\n")), "{en}");
        assert!(en.contains("Repository: own/cs-repo  https://github.com/own/cs-repo\n"), "{en}");
        assert!(en.contains(&format!("    main.js        {hm}\n    manifest.json  {hj}\n    styles.css     {hs}\n")), "{en}");
        assert!(en.contains("may not have been built from this commit"), "{en}");
        // no resolved commit: said so, never a guess; no styles.css: "none"; a fresh install: its version
        o.commit = None;
        o.files.styles = None;
        o.installed = None;
        for (lang, _, _) in crate::i18n::LANGS {
            let t = offer_text(&o, lang);
            let tr = |id: &str| crate::i18n::tr(lang, id, &[]);
            assert!(t.contains(&format!("{}: {} ({})\n", tr("store-install-commit"), tr("store-install-unknown"), tr("store-install-unknown-why"))), "{lang}: {t}");
            assert!(!t.contains(C1), "{lang}");
            assert!(t.contains(&format!("styles.css     {}\n", tr("store-install-none"))), "{lang}: {t}");
            assert!(t.contains(&format!("{}: \"1.2.0\"\n", tr("store-install-version"))) && !t.contains(" -> "), "{lang}: {t}");
        }
        assert!(offer_text(&o, "en").contains("Commit: unknown (the release tag could not be resolved to a commit)\n"));
    }

    #[test]
    fn one_install_question_at_a_time_and_a_pause_after_cancel() {
        let g = Gate::new();
        let t0 = Instant::now();
        let held = g.enter(t0).expect("free");
        assert!(g.enter(t0).err().expect("refused").contains("already in progress"), "a second invoke while the first is asking");
        drop(held);
        let again = g.enter(t0).expect("free again once the first is done");
        g.cancelled(t0);
        drop(again);
        assert!(g.enter(t0 + Duration::from_millis(500)).err().expect("refused").contains("just cancelled"));
        assert!(g.enter(t0 + COOLDOWN - Duration::from_millis(1)).is_err());
        drop(g.enter(t0 + COOLDOWN).expect("after the pause"));
        // an Install (no cancel) adds no pause
        let g = Gate::new();
        drop(g.enter(t0).unwrap());
        drop(g.enter(t0).expect("no pause without a Cancel"));
    }

    /// the command: gate, question slot, then the consented install, whose native question comes
    /// before the pin write; nothing in the command installs without it
    #[test]
    fn store_install_asks_natively_before_it_writes_or_pins() {
        let src = include_str!("plugin_store.rs");
        let a = src.find(concat!("pub(crate) async fn ", "store_install(")).expect("store_install");
        let b = &src[a..a + src[a..].find("\n}\n").expect("end")];
        let gate = b.find("STORE_GATE.enter(").expect("no one-at-a-time gate");
        let admit = b.find("consent::admit()").expect("no place in the question queue");
        let call = b.find("install_consented(").expect("not the consented install");
        let ask = b.find("consent::ask_now(").expect("no native question");
        let pin = b.find("Op::PluginPinSet").expect("no pin");
        assert!(gate < admit && admit < call && call < ask && ask < pin, "order: gate, slot, install_consented(ask, then pin)");
        assert!(b.contains("consent::Kind::StoreInstall"));
        assert!(b.contains("STORE_GATE.cancelled("), "no pause after a Cancel");
        assert!(!b.contains(concat!("install_", "pinned(")), "an install without the question");
    }
}
