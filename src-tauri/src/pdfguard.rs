// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg_attr(not(target_os = "linux"), allow(dead_code))] // Response/NewWindow are judged only by the Linux hook
/* pdfjs-only: a PDF is drawn by OUR code only — the core view and embeds rasterise it in Rust
   (pdf.rs, PNG on opensidian-img:) and the plugin API hands out the vendored, patched PDF.js
   (ui/vendor/pdfjs, ui/plugins/api-functions.js loadPdfJs) that reads bytes over IPC/fetch.
   WebKitGTK's built-in PDF viewer (its own bundled PDF.js, Source/ThirdParty/pdfjs) must never
   display anything in an app webview: we do not control or patch that copy.

   `decide` is THE one decision. It is pure (unit-tested here) and is consulted by:
   - Linux: `attach` — a `decide-policy` handler on every app webview. RESPONSE decisions are
     the ones wry leaves to WebKit's default (wry handles NAVIGATION_ACTION only), and that
     default DISPLAYS application/pdf in WebKit's viewer. Ours answers ignore() for a PDF
     response, for a frame navigation / new window to a .pdf URL and for WebKit's internal
     viewer scheme; every other decision returns false so wry and WebKit decide as before.
   - every platform: main.rs nav_allowed (Tauri on_navigation / wry navguard) refuses a .pdf
     navigation even on the app origin.
   macOS draws PDFs with system WebKit/PDFKit, not PDF.js: not affected, the nav rule still holds. */

/// which webview decision is being asked
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Kind {
    /// a top-level or frame navigation (WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION)
    Navigation,
    /// a navigation that would open a new window (NEW_WINDOW_ACTION)
    NewWindow,
    /// a frame's main resource arrived; display it or not (RESPONSE)
    Response,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Verdict {
    /// not a PDF matter: leave it to the next handler / WebKit
    Pass,
    /// never let WebKit show this
    Ignore,
}

/// WebKit's built-in PDF.js viewer is loaded from this internal scheme
pub const VIEWER_SCHEME: &str = "webkit-pdfjs-viewer";

/// MIME types browsers treat as PDF (lowercased essence, parameters stripped)
const PDF_MIMES: &[&str] = &[
    "application/pdf",
    "application/x-pdf",
    "application/acrobat",
    "application/vnd.pdf",
    "applications/vnd.pdf",
    "text/pdf",
    "text/x-pdf",
];

/// the one decision: should WebKit be stopped from handling this?
pub fn decide(kind: Kind, uri: &str, mime: Option<&str>) -> Verdict {
    if is_viewer_uri(uri) || is_pdf_uri(uri) {
        return Verdict::Ignore;
    }
    match kind {
        Kind::Response if mime.is_some_and(is_pdf_mime) => Verdict::Ignore,
        _ => Verdict::Pass,
    }
}

/// `application/PDF; charset=x` -> true
pub fn is_pdf_mime(m: &str) -> bool {
    let essence = m.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    PDF_MIMES.contains(&essence.as_str())
}

/// the URI's scheme is WebKit's internal PDF viewer
pub fn is_viewer_uri(uri: &str) -> bool {
    let s = uri.trim_start();
    s.len() > VIEWER_SCHEME.len()
        && s.as_bytes()[VIEWER_SCHEME.len()] == b':'
        && s[..VIEWER_SCHEME.len()].eq_ignore_ascii_case(VIEWER_SCHEME)
}

/// the URI's path (query and fragment cut, percent-decoded, any case) names a .pdf
pub fn is_pdf_uri(uri: &str) -> bool {
    let path = match url::Url::parse(uri.trim()) {
        Ok(u) => u.path().to_string(),
        // unparseable: judge the raw text, never wave it through
        Err(_) => uri.split(['?', '#']).next().unwrap_or("").to_string(),
    };
    let p = pct_decode(&path).to_ascii_lowercase();
    let p = p.trim_end_matches(['/', '\0', ' ', '\t']);
    p.ends_with(".pdf")
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = |c: u8| (c as char).to_digit(16);
            if let (Some(a), Some(c)) = (h(b[i + 1]), h(b[i + 2])) {
                out.push((a * 16 + c) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Linux: answer every PDF decision on this webview before WebKit's default can display it.
/// Connected after wry's own handler (build), so wry's navguard still answers navigations first;
/// a decision ours does not claim returns false and reaches WebKit's default unchanged.
#[cfg(target_os = "linux")]
pub fn attach<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>) {
    let r = w.with_webview(|pw| {
        use webkit2gtk::glib::object::Cast; // gtk 0.19 has no glib::Cast at the root
        use webkit2gtk::{
            NavigationPolicyDecision, NavigationPolicyDecisionExt, PolicyDecisionExt, PolicyDecisionType,
            ResponsePolicyDecision, ResponsePolicyDecisionExt, URIRequestExt, URIResponseExt, WebViewExt,
        };
        let wv = pw.inner();
        wv.connect_decide_policy(|_, d, ty| {
            let (kind, uri, mime) = match ty {
                PolicyDecisionType::Response => {
                    let Some(rd) = d.dynamic_cast_ref::<ResponsePolicyDecision>() else { return false };
                    let res = rd.response();
                    let uri = res
                        .as_ref()
                        .and_then(|r| r.uri())
                        .or_else(|| rd.request().and_then(|q| q.uri()))
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    let mime = res.and_then(|r| r.mime_type()).map(|s| s.to_string());
                    (Kind::Response, uri, mime)
                }
                PolicyDecisionType::NavigationAction | PolicyDecisionType::NewWindowAction => {
                    let Some(nd) = d.dynamic_cast_ref::<NavigationPolicyDecision>() else { return false };
                    let uri = nd
                        .navigation_action()
                        .and_then(|a| a.request())
                        .and_then(|q| q.uri())
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    let k = if ty == PolicyDecisionType::NewWindowAction { Kind::NewWindow } else { Kind::Navigation };
                    (k, uri, None)
                }
                _ => return false,
            };
            match decide(kind, &uri, mime.as_deref()) {
                Verdict::Ignore => {
                    eprintln!("[pdfguard] refused {kind:?} {uri} ({}): WebKit's PDF viewer never displays", mime.as_deref().unwrap_or("-"));
                    d.ignore();
                    true
                }
                Verdict::Pass => false,
            }
        });
    });
    if let Err(e) = r {
        eprintln!("[pdfguard] could not attach: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdfguard_response_pdf_mime_is_ignored() {
        for m in ["application/pdf", "Application/PDF", "application/pdf; charset=binary", "application/x-pdf", "text/pdf"] {
            assert_eq!(decide(Kind::Response, "tauri://localhost/blob", Some(m)), Verdict::Ignore, "{m}");
        }
    }

    #[test]
    fn pdfguard_response_other_mime_passes() {
        for m in ["text/html", "image/png", "application/json", "application/pdfx", "application/octet-stream"] {
            assert_eq!(decide(Kind::Response, "tauri://localhost/index.html", Some(m)), Verdict::Pass, "{m}");
        }
        assert_eq!(decide(Kind::Response, "tauri://localhost/index.html", None), Verdict::Pass);
    }

    #[test]
    fn pdfguard_pdf_url_is_ignored_for_every_kind() {
        for k in [Kind::Navigation, Kind::NewWindow, Kind::Response] {
            for u in [
                "tauri://localhost/a.pdf",
                "tauri://localhost/A.PDF?x=1#page=2",
                "file:///home/u/vault/x.pdf",
                "https://example.com/doc.pdf",
                "tauri://localhost/x%2Epdf",
                "tauri://localhost/x.%70%64%66",
                "tauri://localhost/dir/x.pdf/",
                "opensidian-img://localhost/n.pdf?page=1",
                "not a url/x.pdf?y",
            ] {
                assert_eq!(decide(k, u, Some("text/html")), Verdict::Ignore, "{k:?} {u}");
            }
        }
    }

    #[test]
    fn pdfguard_viewer_scheme_is_ignored() {
        for k in [Kind::Navigation, Kind::NewWindow, Kind::Response] {
            for u in ["webkit-pdfjs-viewer://pdfjs/web/viewer.html", "WEBKIT-PDFJS-VIEWER://pdfjs/x", " webkit-pdfjs-viewer:x"] {
                assert_eq!(decide(k, u, None), Verdict::Ignore, "{k:?} {u}");
            }
        }
    }

    #[test]
    fn pdfguard_app_pages_pass() {
        for k in [Kind::Navigation, Kind::NewWindow, Kind::Response] {
            for u in ["tauri://localhost/", "tauri://localhost/index.html", "tauri://localhost/pdf/view.js", "tauri://localhost/x.pdf.html", "https://a.pdf.example/"] {
                assert_eq!(decide(k, u, Some("text/html")), Verdict::Pass, "{k:?} {u}");
            }
        }
    }

    #[test]
    fn pdfguard_navigation_ignores_mime() {
        // a navigation has no response yet: only the URL can be judged
        assert_eq!(decide(Kind::Navigation, "tauri://localhost/index.html", Some("application/pdf")), Verdict::Pass);
    }

    #[test]
    fn pdfguard_attached_to_app_window() {
        let main = include_str!("main.rs");
        let pw = &main[main.find("fn page_window(").expect("page_window")..];
        let pw = &pw[..pw.find("\n}\n").expect("end")];
        assert!(pw.contains("pdfguard::attach(&w);"), "page_window must attach the PDF policy hook");
        let nav = &main[main.find("fn nav_allowed(").expect("nav_allowed")..];
        assert!(nav[..nav.find("\n}\n").unwrap()].contains("pdfguard::decide(pdfguard::Kind::Navigation"));
    }

    /// our own path: loadPdfJs hands out only the PDF.js it imported itself, after asserting its
    /// version equals the vendored pin (vendor.lock.json and the bytes agree); a foreign
    /// window.pdfjsLib is never returned
    #[test]
    fn pdfguard_loadpdfjs_asserts_vendored_version() {
        let js = include_str!("../../ui/plugins/api-functions.js");
        let lock = include_str!("../../ui/vendor/vendor.lock.json");
        let pdf = include_str!("../../ui/vendor/pdfjs/pdf.min.mjs");
        let l = &lock[lock.find("\"name\": \"pdfjs-dist\"").expect("pdfjs-dist in lock")..];
        let l = &l[l.find("\"version\": \"").expect("version") + 12..];
        let pin = &l[..l.find('"').unwrap()];
        assert!(js.contains(&format!("const PDFJS_VERSION = \"{pin}\";")), "PDFJS_VERSION != lock {pin}");
        assert!(pdf.contains(&format!("=\"{pin}\"")), "vendored pdf.min.mjs is not {pin}");
        let f = js.find("function loadPdfJs() {").expect("loadPdfJs");
        let b = &js[f..f + js[f..].find("\n    }\n").expect("loadPdfJs end")];
        assert!(!b.contains("return Promise.resolve(window.pdfjsLib)"), "a foreign window.pdfjsLib must not be handed out");
        let check = b.find("mod.version !== PDFJS_VERSION").expect("version assertion");
        assert!(check < b.find("window.pdfjsLib = lib").expect("publish"), "version asserted before publishing");
        assert!(b.contains("pdfjsOurs = lib;"), "only our import is remembered");
        assert!(!js.contains("enableScripting: true") && !js.contains("enableScripting:true"), "never enable PDF scripting");
    }
}
