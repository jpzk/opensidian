// SPDX-License-Identifier: GPL-3.0-or-later
// PDF export: markdown -> standalone HTML -> WebKitGTK print to PDF.
//
// This module has no Tauri dependency. The command in main.rs reads the note
// and images through vaultfs, calls `render_html_with` here and then prints on the
// GTK main thread with `start_print_on_main`. Remote images are fetched only
// for an explicit export, under `crate::net_allowed`, with timeouts, a byte
// cap and https/http-only redirects. The page is rendered into a temporary
// PDF and written beside the note by the command through vaultfs.

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::collections::HashMap;

pub const MAX_IMAGE_BYTES: u64 = 12 * 1024 * 1024;
const MAX_REMOTE_REDIRECTS: usize = 5;

/// F1e: at most this many remote images are fetched per export (each costs
/// requests and up to the per-request deadline).
pub const MAX_REMOTE_IMAGES: usize = 50;
/// F1e: total remote image bytes per export, on top of MAX_IMAGE_BYTES each.
pub const MAX_REMOTE_TOTAL_BYTES: u64 = 50 * 1024 * 1024;

/// F1a/F1e: the remote-image policy of ONE export. `allowed` is the effective
/// Settings > Security "Load external resources" (remoteMedia; off by default,
/// forced off by offline and lockdown in security::effective). Off = the
/// fetcher is never called and the image renders as its alt text. On = at most
/// MAX_REMOTE_IMAGES fetch attempts and MAX_REMOTE_TOTAL_BYTES in total; each
/// fetch gets the smaller of MAX_IMAGE_BYTES and the bytes left as its cap.
pub struct RemoteBudget {
    allowed: bool,
    attempts: usize,
    bytes: u64,
}

impl RemoteBudget {
    pub fn new(allowed: bool) -> Self {
        RemoteBudget { allowed, attempts: 0, bytes: 0 }
    }

    pub fn fetch(&mut self, url: &str, fetch: &mut dyn FnMut(&str, u64) -> Result<Vec<u8>, String>) -> Option<Vec<u8>> {
        if !self.allowed {
            eprintln!("[pdf] remote image skipped (Load external resources is off)");
            return None;
        }
        if self.attempts >= MAX_REMOTE_IMAGES {
            eprintln!("[pdf] remote image skipped: over {MAX_REMOTE_IMAGES} images per export");
            return None;
        }
        let left = MAX_REMOTE_TOTAL_BYTES.saturating_sub(self.bytes);
        if left == 0 {
            eprintln!("[pdf] remote image skipped: over {MAX_REMOTE_TOTAL_BYTES} bytes per export");
            return None;
        }
        self.attempts += 1;
        let bytes = fetch(url, MAX_IMAGE_BYTES.min(left)).map_err(|e| eprintln!("[pdf] {e}")).ok()?;
        // a fetcher that ignored its cap still cannot push the export past it
        if bytes.len() as u64 > left {
            self.bytes = MAX_REMOTE_TOTAL_BYTES;
            return None;
        }
        self.bytes += bytes.len() as u64;
        Some(bytes)
    }
}

/// F1d: ask first, render after. `render` (which resolves images and so may
/// fetch remote ones) runs only once the save dialog returned a path; a
/// cancelled dialog (Ok(None)) or a dialog error renders and fetches nothing.
pub fn render_after_dialog<P, R>(ask: impl FnOnce() -> Result<Option<P>, String>, render: impl FnOnce() -> R) -> Result<Option<(P, R)>, String> {
    let Some(p) = ask()? else {
        return Ok(None);
    };
    Ok(Some((p, render())))
}

/// Print CSS, written from our own measurements. It does not use ui/style.css
/// so the exported document is stable and independent of the app theme.
/* WebKitGTK lays out at 90dpi and writes PDF at 72pt/in: one layout CSS px
   becomes 0.8pt. The reference PDF uses 0.75pt per CSS px (96dpi), so all
   layout lengths below are the measured reference values times 15/16. */
const K: f64 = 0.9375;
/// Standalone print page policy: inline scripts/styles (MathJax, Mermaid,
/// Prism) and data: images/fonts only. It allows no network, frame, object,
/// form or base-URI target; it backs the trusted-vault gate, not replaces it.
const EXPORT_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'; frame-src 'none'; object-src 'none'";
const EXPORT_CSS: &str = r#"
* { box-sizing: border-box; }
html, body { margin: 0; padding: 0; }
body { font-family: Arial, Helvetica, sans-serif; font-size: 1rem; line-height: 1.5; color: #000; background: #fff; }
.export-doc { display: flow-root; }
.export-doc > .keep-block:first-child > h1:first-child { margin-bottom: 15.74px; }
.export-doc > .keep-block:first-child > h1 + h1 { margin-bottom: 11.54px; }
.export-doc > :last-child,
.export-doc > :last-child > :last-child,
.export-doc > :last-child > :last-child > :last-child,
.export-doc > :last-child > :last-child > :last-child > :last-child { margin-bottom: 0 !important; }
.math-block { margin: 1em 0; text-align: center; break-inside: avoid; page-break-inside: avoid; }
.math-display { display: block; margin: 1em 0; text-align: center; }
.export-doc mjx-assistive-mml { display: none !important; }
p { margin: 0 0 14.0625px; orphans: 2; widows: 2; break-inside: avoid; }
h1, h2, h3, h4, h5, h6 { color: #000; font-weight: 700; margin: 15px 0; line-height: 1.3; }
.export-doc.keep-headings h1, .export-doc.keep-headings h2, .export-doc.keep-headings h3,
.export-doc.keep-headings h4, .export-doc.keep-headings h5, .export-doc.keep-headings h6 {
  break-after: avoid; page-break-after: avoid; break-inside: avoid; page-break-inside: avoid; }
.keep-block { break-inside: avoid; page-break-inside: avoid; }
.table-block { break-inside: avoid; page-break-inside: avoid; }
.list-head { margin-bottom: 0; }
.list-continue { margin-top: 0; }
h1 { font-size: 1.617857rem; margin: 0 0 12.7px; }
h2 { font-size: 1.461429rem; margin: 16.4px 0 12px; }
.mermaid-diagram + .keep-block > h2 { margin-top: 14.3px; }
h3 { font-size: 1.317857rem; margin-top: 13.2px; }
h4 { font-size: 1.187857rem; }
h5 { font-size: 1.075714rem; }
h6 { font-size: 1rem; }
hr { border: 0; height: 1.875px; background: #e4e4e4; margin: 28.125px 0; }
ul, ol { margin: 0 0 14.0625px; padding: 0 0 0 21.88125px; }
ul ul, ol ol, ul ol, ol ul { margin: 0; padding-left: 29.53125px; }
ul ul, ul ul ul { list-style-type: disc; }
li { margin: 1.875px 0; }
li::marker { color: #ababab; }
li > p { margin: 0; }
li.task-item { list-style: none; margin-left: -19.5375px; }
.task-box { display: inline-block; vertical-align: -2.34375px; width: 12.1875px; height: 12.1875px; box-sizing: border-box; border-radius: 2.8125px; margin-right: 8.2875px; position: relative; }
.task-box.unchecked { border: 0.9375px solid #ababab; }
.task-box.checked { background: #8400f7; }
.task-box.checked::after { content: ""; position: absolute; left: 3.84px; top: 1.4px; width: 3.19px; height: 6.56px; border: solid #fff; border-width: 0 1.5px 1.5px 0; transform: rotate(45deg); }
li.task-item.checked { color: #5c5c5c; text-decoration: line-through; }
blockquote { margin: 0 0 14.0625px; padding: 0 0 0 22.5px; border-left: 1.875px solid #8400f7; }
blockquote p { margin: 0 0 14.0625px; }
blockquote > :last-child { margin-bottom: 0; }
pre { margin: 13.125px 0; padding: 11.25px 15px; background: #E2E9ED; border-radius: 0; overflow: hidden; white-space: pre; word-wrap: normal; font-family: "DejaVu Sans Mono", monospace; font-size: 0.875rem; line-height: 1.5; color: #23677A; }
pre code { font-family: inherit; font-size: inherit; line-height: inherit; background: transparent; padding: 0; border-radius: 0; white-space: pre; color: #23677A; display: block; }
pre code span { color: inherit; }
pre code .token.string, pre code .token.char { color: #4C626B; }
code { font-family: "DejaVu Sans Mono", monospace; font-size: 0.875rem; background: #fafafa; border-radius: 3.75px; padding: 1.875px 3.28125px; color: #222; }
/* The outer frame is the table's own border so all four sides are one rounded
   stroke in the same colour; cells draw only the inner grid lines, and the
   edge cells drop the side that would double the frame. */
table { border-collapse: separate; border-spacing: 0; width: auto; margin: 26.7px 0 26.7px; border: 0.9375px solid #e4e4e4; border-radius: 3.75px; }
th, td { border: 0; border-right: 0.9375px solid #e4e4e4; border-bottom: 0.9375px solid #e4e4e4; padding: 2.45px 7.5px; line-height: 1.5; color: #222; vertical-align: top; }
th { font-weight: 700; text-align: left; }
tr > th:last-child, tr > td:last-child { border-right: 0; }
tbody > tr:last-child > th, tbody > tr:last-child > td { border-bottom: 0; }
table > :first-child > tr:first-child > :first-child { border-top-left-radius: 3.75px; }
table > :first-child > tr:first-child > :last-child { border-top-right-radius: 3.75px; }
table > :last-child > tr:last-child > :first-child { border-bottom-left-radius: 3.75px; }
table > :last-child > tr:last-child > :last-child { border-bottom-right-radius: 3.75px; }
th p, td p { margin: 0; }
thead { display: table-header-group; }
tfoot { display: table-footer-group; }
tr { break-inside: avoid; }
img { max-width: 100%; height: auto; zoom: 0.9375; }
.mermaid-diagram { margin: 8.9px 0; text-align: left; break-inside: avoid; page-break-inside: avoid; }
.keep-block > h1 + .mermaid-diagram, .keep-block > h2 + .mermaid-diagram,
.keep-block > h3 + .mermaid-diagram, .keep-block > h4 + .mermaid-diagram { margin-top: -9.4px; }
.keep-block > h1 + .mermaid-diagram { margin-top: 9.8px; }
.mermaid-error { margin: -1.4pt 0 13.125px; padding: 0; background: transparent; color: #A83836; font-family: "DejaVu Sans Mono", monospace; font-size: 0.8125rem; line-height: 1.45; white-space: pre; }
.mermaid-diagram svg { max-width: 100%; height: auto; display: block; zoom: 0.9375; }
.export-doc.center-mermaid .mermaid-diagram { text-align: center; }
.export-doc.center-mermaid .mermaid-diagram svg { display: inline-block; }
.img-alt { color: #5c5c5c; }
a { color: #7e00e6; text-decoration: underline; }
.fnref { font-size: 0.832857rem; line-height: 0; vertical-align: super; }
.fnref a { color: #7e00e6; text-decoration: none; }
.footnotes { margin: 0; }
.footnote { display: flex; font-size: 0.875rem; line-height: 1.5; color: #000; margin: 0 0 3.75px 6.384375px; }
.fn-num { flex: 0 0 12.778125px; width: 12.778125px; color: #ababab; }
.fn-body { flex: 1 1 auto; min-width: 0; }
.fn-body p { margin: 0; }
.fn-back { color: #ababab; text-decoration: none; margin-left: 3.75px; }
/* Prism token colours (the app's own light palette) */
.token.comment, .token.prolog, .token.doctype, .token.cdata { color: #ababab; }
.token.punctuation { color: #5c5c5c; }
.token.namespace { opacity: .7; }
.token.property, .token.tag, .token.constant, .token.symbol, .token.deleted { color: #00bebc; }
.token.boolean, .token.number { color: #7852ed; }
.token.selector, .token.attr-name, .token.string, .token.char, .token.builtin, .token.inserted,
.token.triple-quoted-string, .token.string-interpolation { color: #08b94e; }
.token.operator, .token.entity, .token.url, .language-css .token.string, .style .token.string { color: #e83146; }
.token.atrule, .token.attr-value, .token.keyword { color: #d53883; }
.token.function, .token.class-name { color: #dfac00; }
.export-doc pre code, .export-doc pre code .token { color: #23677A; }
.export-doc pre code .token.string, .export-doc pre code .token.char { color: #4C626B; }
/* Neutral palette (Matugen print rules): black/grey only, no accent colours. */
.export-doc.neutral-colors { color: #000; background: #fff; }
.export-doc.neutral-colors a { color: #000; }
.export-doc.neutral-colors hr { background: #aaaaaa; }
.export-doc.neutral-colors li::marker { color: #666666; }
.export-doc.neutral-colors .task-box.unchecked { border-color: #888888; }
.export-doc.neutral-colors .task-box.checked { background: #333333; }
.export-doc.neutral-colors li.task-item.checked { color: #333333; }
.export-doc.neutral-colors blockquote { border-left-color: #888888; background: #f5f5f5; color: #333333;
  padding: 9.375px 12px 9.375px 22.5px; }
.export-doc.neutral-colors pre, .export-doc.neutral-colors code { background: #f5f5f5; color: #000; }
.export-doc.neutral-colors th, .export-doc.neutral-colors td { border-color: #aaaaaa; color: #000; }
.export-doc.neutral-colors table { border-color: #aaaaaa; }
.export-doc.neutral-colors th { background: #f0f0f0; }
.export-doc.neutral-colors .img-alt { color: #444444; }
.export-doc.neutral-colors .fnref a { color: #000; }
.export-doc.neutral-colors .fn-num, .export-doc.neutral-colors .fn-back { color: #666666; }
.export-doc.neutral-colors mark { background: transparent; color: inherit; font-weight: 700; }
.export-doc.neutral-colors .token.comment, .export-doc.neutral-colors .token.prolog,
.export-doc.neutral-colors .token.doctype, .export-doc.neutral-colors .token.cdata { color: #666666; }
.export-doc.neutral-colors .token.punctuation { color: #333333; }
.export-doc.neutral-colors .token.namespace { opacity: .7; }
.export-doc.neutral-colors .token.property, .export-doc.neutral-colors .token.tag,
.export-doc.neutral-colors .token.constant, .export-doc.neutral-colors .token.symbol,
.export-doc.neutral-colors .token.deleted { color: #444444; }
.export-doc.neutral-colors .token.boolean, .export-doc.neutral-colors .token.number { color: #222222; }
.export-doc.neutral-colors .token.selector, .export-doc.neutral-colors .token.attr-name,
.export-doc.neutral-colors .token.string, .export-doc.neutral-colors .token.char,
.export-doc.neutral-colors .token.builtin, .export-doc.neutral-colors .token.inserted,
.export-doc.neutral-colors .token.triple-quoted-string,
.export-doc.neutral-colors .token.string-interpolation { color: #555555; }
.export-doc.neutral-colors .token.operator, .export-doc.neutral-colors .token.entity,
.export-doc.neutral-colors .token.url, .export-doc.neutral-colors .language-css .token.string,
.export-doc.neutral-colors .style .token.string { color: #333333; }
.export-doc.neutral-colors .token.atrule, .export-doc.neutral-colors .token.attr-value,
.export-doc.neutral-colors .token.keyword { color: #000; font-weight: 600; }
.export-doc.neutral-colors .token.function, .export-doc.neutral-colors .token.class-name { color: #111111; }
"#;

pub const PAGE_SIZES: [(&str, &str); 5] = [
    ("A4", "iso_a4"),
    ("A3", "iso_a3"),
    ("A5", "iso_a5"),
    ("Letter", "na_letter"),
    ("Legal", "na_legal"),
];

pub fn paper_name(size: &str) -> &'static str {
    PAGE_SIZES
        .iter()
        .find(|(label, _)| label.eq_ignore_ascii_case(size))
        .map(|(_, id)| *id)
        .unwrap_or("iso_a4")
}

/// Margin presets: GTK page margin (mm) and the body padding (px) that keeps
/// the body-column offset derived from the reference. Normal gives 720px of
/// printable width on A4 (9.87mm on each side) and 32px of inner padding.
pub fn margin_setup(margin: &str) -> (&'static str, f64, u32) {
    match margin.to_ascii_lowercase().as_str() {
        "none" => ("none", 0.0, 0),
        "minimal" => ("minimal", 6.35, 24),
        _ => ("normal", 27.75 * 25.4 / 72.0, 32),
    }
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

/// Inline HTML allowed in an exported note: harmless formatting only.
fn safe_inline_tag(raw: &str) -> Option<String> {
    let t = raw.trim();
    if !t.starts_with('<') || !t.ends_with('>') {
        return None;
    }
    let inner = &t[1..t.len() - 1];
    let (closing, name) = match inner.strip_prefix('/') {
        Some(r) => (true, r.trim()),
        None => (false, inner.trim()),
    };
    let n = name.to_ascii_lowercase();
    let (n, br) = if n == "br" || n == "br/" || n == "br /" { ("br", true) } else { (n.as_str(), false) };
    if !matches!(n, "u" | "sup" | "sub" | "b" | "i" | "strong" | "em" | "s" | "del" | "mark" | "br") {
        return None;
    }
    if n == "br" {
        return Some("<br>".into());
    }
    if br {
        return None;
    }
    Some(if closing { format!("</{n}>") } else { format!("<{n}>") })
}

fn url_spans(s: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    while from < s.len() {
        let hit = ["https://", "http://"]
            .iter()
            .filter_map(|p| s[from..].find(p).map(|i| from + i))
            .min();
        let Some(a) = hit else { break };
        let ok_before = a == 0
            || s[..a].chars().next_back().is_some_and(|c| c.is_whitespace() || matches!(c, '(' | '*' | '_' | '~' | '"'));
        let mut b = s[a..].find(|c: char| c.is_whitespace() || c == '<').map_or(s.len(), |i| a + i);
        loop {
            let t = &s[a..b];
            match t.chars().next_back() {
                Some('?' | '!' | '.' | ',' | ':' | ';' | '*' | '_' | '~' | '\'' | '"') => b -= 1,
                Some(')') if t.matches(')').count() > t.matches('(').count() => b -= 1,
                _ => break,
            }
        }
        let scheme = if s[a..].starts_with("https://") { 8 } else { 7 };
        if ok_before && b > a + scheme {
            out.push((a, b));
            from = b;
        } else {
            from = a + scheme;
        }
    }
    out
}

fn push_linkified(out: &mut String, text: &str, linkify: bool, ctx: &mut RenderCtx) {
    if !linkify {
        out.push_str(&esc(text));
        return;
    }
    let mut at = 0;
    for (a, b) in url_spans(text) {
        out.push_str(&esc(&text[at..a]));
        let u = esc(&text[a..b]);
        let style = ctx.link_mark(Some(text[a..b].to_string()), None, None);
        out.push_str(&format!("<a href=\"{u}\"{style}>{u}</a>"));
        at = b;
    }
    out.push_str(&esc(&text[at..]));
}

/// Is a wikilink embed target one of the vault image types?
fn is_image_embed_target(target: &str) -> bool {
    let path = target.split(['#', '?']).next().unwrap_or(target);
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg")
}

/// Obsidian wikilink image embeds `![[pic.png]]` / `![[pic.png|alt]]` render
/// as images, like the markdown `![alt](pic.png)` form. pulldown emits the
/// brackets as separate text events, so the caller coalesces consecutive text
/// first. Non-image embeds stay literal text.
fn push_text(out: &mut String, text: &str, linkify: bool, ctx: &mut RenderCtx) {
    let mut at = 0usize;
    while let Some(rel) = text[at..].find("![[") {
        let start = at + rel;
        let open_end = start + 3;
        let Some(close_rel) = text[open_end..].find("]]") else { break };
        let close = open_end + close_rel;
        let inner = &text[open_end..close];
        if inner.contains('\n') || inner.is_empty() {
            push_linkified(out, &text[at..open_end], linkify, ctx);
            at = open_end;
            continue;
        }
        let (target, alt) = match inner.split_once('|') {
            Some((t, a)) => (t, a),
            None => (inner, ""),
        };
        if !is_image_embed_target(target) {
            push_linkified(out, &text[at..close + 2], linkify, ctx);
            at = close + 2;
            continue;
        }
        push_linkified(out, &text[at..start], linkify, ctx);
        let alt_text = if alt.is_empty() { target } else { alt };
        match (ctx.img)(target) {
            Some(src) => out.push_str(&format!("<img src=\"{}\" alt=\"{}\">", esc(&src), esc(alt_text))),
            None => out.push_str(&format!("<span class=\"img-alt\">{}</span>", esc(alt_text))),
        }
        at = close + 2;
    }
    if at < text.len() {
        push_linkified(out, &text[at..], linkify, ctx);
    }
}

/// F2: the only URI schemes a PDF link annotation may carry (the app's
/// open_external policy: http, https, mailto). Deny by default: no scheme, an
/// empty or malformed scheme, or anything else is refused. In-document `#`
/// anchors are handled by the caller and never reach here.
pub fn link_scheme_ok(uri: &str) -> bool {
    let Some((scheme, _)) = uri.split_once(':') else {
        return false;
    };
    let well_formed = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    well_formed && matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "mailto")
}

/// One clickable region of the document. Mark indexes are colours of an
/// almost transparent background box painted on the element (rgb(1, g, b) at
/// alpha 0.004); `pdflinks` finds the box on each printed page and writes a
/// real PDF link annotation over it. `uri` opens an address, `to` jumps to
/// another mark (footnote references and their back links).
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub uri: Option<String>,
    pub to: Option<usize>,
}

pub struct Rendered {
    pub html: String,
    pub marks: Vec<Mark>,
}

struct RenderCtx<'a> {
    img: &'a mut dyn FnMut(&str) -> Option<String>,
    refs: HashMap<String, usize>,
    order: Vec<String>,
    defs: HashMap<String, String>,
    marks: Vec<Mark>,
    ids: HashMap<String, usize>,
    pending: Vec<(usize, String)>,
}

impl<'a> RenderCtx<'a> {
    fn style_for(&self, i: usize) -> String {
        format!(" style=\"background-color:rgba(1,{},{},0.004)\"", i >> 8, i & 255)
    }

    /// A link mark: an external address, or a jump to the element `target`.
    fn link_mark(&mut self, uri: Option<String>, target: Option<String>, id: Option<String>) -> String {
        let i = self.marks.len();
        self.marks.push(Mark { uri, to: None });
        if let Some(t) = target {
            self.pending.push((i, t));
        }
        if let Some(id) = id {
            self.ids.insert(id, i);
        }
        self.style_for(i)
    }

    /// A jump destination: marked so `pdflinks` knows where it lands.
    fn target_mark(&mut self, id: &str) -> String {
        let i = self.marks.len();
        self.marks.push(Mark { uri: None, to: None });
        self.ids.insert(id.to_string(), i);
        self.style_for(i)
    }
}

fn render_events(evs: &[Event], ctx: &mut RenderCtx) -> String {
    let mut out = String::new();
    let mut in_link = false;
    let mut link_open: Vec<bool> = Vec::new();
    let mut li_stack: Vec<Option<usize>> = Vec::new();
    let mut list_stack: Vec<bool> = Vec::new();
    let mut tables: Vec<(Vec<Alignment>, usize, bool)> = Vec::new();
    let mut code_block: Option<String> = None;
    let mut i = 0;
    while i < evs.len() {
        match &evs[i] {
            Event::Start(tag) => match tag {
                Tag::Paragraph => out.push_str("<p>"),
                Tag::Heading { level, .. } => {
                    let lv = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    out.push_str(&format!("<h{lv}>"));
                }
                Tag::BlockQuote(_) => out.push_str("<blockquote>"),
                Tag::CodeBlock(kind) => {
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or("").to_ascii_lowercase(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    code_block = Some(lang.clone());
                    if lang.is_empty() {
                        out.push_str("<pre><code>");
                    } else {
                        let l = esc(&lang);
                        out.push_str(&format!("<pre class=\"language-{l}\"><code class=\"language-{l}\">"));
                    }
                }
                Tag::HtmlBlock => {}
                Tag::List(start) => {
                    list_stack.push(start.is_some());
                    match start {
                        Some(n) if *n != 1 => out.push_str(&format!("<ol start=\"{n}\">")),
                        Some(_) => out.push_str("<ol>"),
                        None => out.push_str("<ul>"),
                    }
                }
                Tag::Item => {
                    li_stack.push(Some(out.len()));
                    out.push_str("<li>");
                }
                Tag::FootnoteDefinition(label) => {
                    // find the matching End(FootnoteDefinition); definitions do not nest
                    let mut depth = 1usize;
                    let mut j = i + 1;
                    while j < evs.len() {
                        match &evs[j] {
                            Event::Start(Tag::FootnoteDefinition(_)) => depth += 1,
                            Event::End(TagEnd::FootnoteDefinition) => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                    let inner = render_events(&evs[i + 1..j.min(evs.len())], ctx);
                    ctx.defs.insert(label.to_string(), inner);
                    i = j + 1;
                    continue;
                }
                Tag::Table(aligns) => {
                    tables.push((aligns.clone(), 0, false));
                    out.push_str("<table>");
                }
                Tag::TableHead => {
                    if let Some(t) = tables.last_mut() {
                        t.2 = true;
                        t.1 = 0;
                    }
                    out.push_str("<thead>");
                }
                Tag::TableRow => {
                    if let Some(t) = tables.last_mut() {
                        t.1 = 0;
                    }
                    out.push_str("<tr>");
                }
                Tag::TableCell => {
                    let (is_head, align) = tables
                        .last()
                        .map(|(a, col, head)| (*head, a.get(*col).copied().unwrap_or(Alignment::None)))
                        .unwrap_or((false, Alignment::None));
                    let tag = if is_head { "th" } else { "td" };
                    let style = match align {
                        Alignment::Left => " style=\"text-align:left\"",
                        Alignment::Center => " style=\"text-align:center\"",
                        Alignment::Right => " style=\"text-align:right\"",
                        Alignment::None => "",
                    };
                    out.push_str(&format!("<{tag}{style}>"));
                    if let Some(t) = tables.last_mut() {
                        t.1 += 1;
                    }
                }
                Tag::Emphasis => out.push_str("<em>"),
                Tag::Strong => out.push_str("<strong>"),
                Tag::Strikethrough => out.push_str("<del>"),
                Tag::Superscript => out.push_str("<sup>"),
                Tag::Subscript => out.push_str("<sub>"),
                Tag::Link { dest_url, .. } => {
                    in_link = true;
                    let href = dest_url.as_ref();
                    // F2: only in-document anchors and http/https/mailto become
                    // links. Any other target (javascript:, file:, smb:, a bare
                    // relative path, ...) is plain text: no <a>, no mark, so no
                    // PDF URI action.
                    let style = match href.strip_prefix('#') {
                        Some(target) => Some(ctx.link_mark(None, Some(target.to_string()), None)),
                        None if link_scheme_ok(href) => Some(ctx.link_mark(Some(href.to_string()), None, None)),
                        None => None,
                    };
                    link_open.push(style.is_some());
                    if let Some(style) = style {
                        out.push_str(&format!("<a href=\"{}\"{}>", esc(href), style));
                    }
                }
                Tag::Image { dest_url, .. } => {
                    // image alt text arrives as Text until End(Image)
                    let mut alt = String::new();
                    let mut j = i + 1;
                    while j < evs.len() {
                        match &evs[j] {
                            Event::End(TagEnd::Image) => break,
                            Event::Text(t) | Event::Code(t) => alt.push_str(t),
                            _ => {}
                        }
                        j += 1;
                    }
                    let src = (ctx.img)(dest_url);
                    match src {
                        Some(u) => out.push_str(&format!("<img src=\"{}\" alt=\"{}\">", esc(&u), esc(&alt))),
                        None => out.push_str(&format!("<span class=\"img-alt\">{}</span>", esc(&alt))),
                    }
                    i = j + 1;
                    continue;
                }
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::Paragraph => out.push_str("</p>"),
                TagEnd::Heading(level) => {
                    let lv = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    out.push_str(&format!("</h{lv}>"));
                }
                TagEnd::BlockQuote(_) => out.push_str("</blockquote>"),
                TagEnd::CodeBlock => {
                    out.push_str("</code></pre>");
                    code_block = None;
                }
                TagEnd::HtmlBlock => {}
                TagEnd::List(_) => {
                    let ordered = list_stack.pop().unwrap_or(false);
                    out.push_str(if ordered { "</ol>" } else { "</ul>" });
                }
                TagEnd::Item => {
                    out.push_str("</li>");
                    li_stack.pop();
                }
                TagEnd::FootnoteDefinition => {}
                TagEnd::Table => {
                    tables.pop();
                    out.push_str("</table>");
                }
                TagEnd::TableHead => {
                    if let Some(t) = tables.last_mut() {
                        t.2 = false;
                    }
                    out.push_str("</thead>");
                }
                TagEnd::TableRow => out.push_str("</tr>"),
                TagEnd::TableCell => {
                    let head = tables.last().map(|t| t.2).unwrap_or(false);
                    out.push_str(if head { "</th>" } else { "</td>" });
                }
                TagEnd::Emphasis => out.push_str("</em>"),
                TagEnd::Strong => out.push_str("</strong>"),
                TagEnd::Strikethrough => out.push_str("</del>"),
                TagEnd::Superscript => out.push_str("</sup>"),
                TagEnd::Subscript => out.push_str("</sub>"),
                TagEnd::Link => {
                    in_link = false;
                    if link_open.pop().unwrap_or(false) {
                        out.push_str("</a>");
                    }
                }
                TagEnd::Image => {}
                _ => {}
            },
            Event::InlineMath(t) => {
                if t.starts_with(char::is_whitespace) || t.ends_with(char::is_whitespace) {
                    out.push('$');
                    out.push_str(&esc(t));
                    out.push('$');
                } else {
                    out.push_str(&format!("<span class=\"math math-inline\">{}</span>", esc(t)));
                }
            }
            Event::DisplayMath(t) => {
                out.push_str(&format!("<span class=\"math math-display\">{}</span>", esc(t)));
            }
            Event::Text(t) => {
                if let Some(lang) = code_block.as_ref() {
                    let _ = lang;
                    out.push_str(&esc(t));
                } else {
                    push_text(&mut out, t, !in_link, ctx);
                }
            }
            Event::Code(t) => out.push_str(&format!("<code>{}</code>", esc(t))),
            Event::Html(t) | Event::InlineHtml(t) => match safe_inline_tag(t) {
                Some(tag) => out.push_str(&tag),
                None => out.push_str(&esc(t)),
            },
            Event::FootnoteReference(label) => {
                let n = match ctx.refs.get(label.as_ref()) {
                    Some(n) => *n,
                    None => {
                        let n = ctx.order.len() + 1;
                        ctx.refs.insert(label.to_string(), n);
                        ctx.order.push(label.to_string());
                        n
                    }
                };
                let style = ctx.link_mark(None, Some(format!("fn-{n}")), Some(format!("fnref-{n}")));
                out.push_str(&format!(
                    "<sup class=\"fnref\"><a href=\"#fn-{n}\" id=\"fnref-{n}\"{style}>[{n}]</a></sup>"
                ));
            }
            Event::SoftBreak => out.push('\n'),
            Event::HardBreak => out.push_str("<br>"),
            Event::Rule => out.push_str("<hr>"),
            Event::TaskListMarker(checked) => {
                if let Some(slot) = li_stack.last_mut() {
                    if let Some(p) = slot.take() {
                        if out[p..].starts_with("<li>") {
                            let rest = out.split_off(p + 4);
                            out.truncate(p);
                            if *checked {
                                out.push_str("<li class=\"task-item checked\"><span class=\"task-box checked\"></span>");
                            } else {
                                out.push_str("<li class=\"task-item\"><span class=\"task-box unchecked\"></span>");
                            }
                            out.push_str(&rest);
                        }
                    }
                }
            }
        }
        i += 1;
    }
    let _ = li_stack;
    out
}

fn is_indented_ordered(line: &str) -> bool {
    let s = line.trim_end_matches(['\n', '\r']);
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i] == b' ' {
        i += 1;
    }
    if i != 3 {
        return false;
    }
    let mut j = i;
    while j < b.len() && b[j].is_ascii_digit() {
        j += 1;
    }
    j > i && (s[j..].starts_with(". ") || s[j..].starts_with(") "))
}

/// pulldown-cmark follows CommonMark and does not let an ordered sublist that
/// starts at a number other than 1 interrupt the item paragraph (`2. ...` then
/// a 3-space `3. ...`). Obsidian renders that indented line as a nested item,
/// so give the parser a blank line before the first such line in a run.
fn normalize_nested_ordered(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut fence = false;
    let mut prev_blank = true;
    let mut prev_indented = false;
    for line in src.split_inclusive('\n') {
        let t = line.trim_start_matches(' ');
        let is_fence = t.starts_with("```") || t.starts_with("~~~");
        let ind = is_indented_ordered(line);
        if !fence && !prev_blank && ind && !prev_indented {
            out.push('\n');
        }
        out.push_str(line);
        if is_fence {
            fence = !fence;
        }
        prev_blank = line.trim().is_empty();
        prev_indented = ind;
    }
    out
}

/// Top-level element spans (start, end, tag name) of the generated body HTML.
/// The renderer only emits well-formed tags, with `<`, `>` escaped in text and
/// attributes; void tags end at `>`.
fn top_level_elements(html: &str) -> Vec<(usize, usize, String)> {
    let b = html.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut cur: Option<(usize, String)> = None;
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        let start = i;
        let closing = i + 1 < b.len() && b[i + 1] == b'/';
        let name_start = i + if closing { 2 } else { 1 };
        let mut j = name_start;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'-') {
            j += 1;
        }
        let mut k = j;
        while k < b.len() && b[k] != b'>' {
            k += 1;
        }
        if k >= b.len() {
            break;
        }
        let name = html[name_start..j].to_ascii_lowercase();
        let end = k + 1;
        let self_closing = k > start && b[k - 1] == b'/';
        let void = matches!(
            name.as_str(),
            "br" | "hr" | "img" | "meta" | "link" | "input" | "source" | "col" | "area" | "base" | "embed" | "param" | "track" | "wbr"
        );
        if closing {
            if depth > 0 {
                depth -= 1;
            }
            if depth == 0 {
                if let Some((s, tag)) = cur.take() {
                    out.push((s, end, tag));
                }
            }
        } else if void || self_closing {
            if depth == 0 {
                out.push((start, end, name));
            }
        } else {
            if depth == 0 {
                cur = Some((start, name.clone()));
            }
            depth += 1;
        }
        i = end;
    }
    out
}

fn is_heading_tag(tag: &str) -> bool {
    matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

/// Wrap every top-level `<table>` in an unbreakable wrapper. A table that
/// fits the page stays whole on one page; a table taller than a page still
/// splits across pages without clipping its rows.
fn wrap_tables(html: &str) -> String {
    let els = top_level_elements(html);
    let mut out = String::with_capacity(html.len() + 64);
    let mut cursor = 0usize;
    for (start, end, tag) in els {
        if tag == "table" {
            out.push_str(&html[cursor..start]);
            out.push_str("<div class=\"table-block\">");
            out.push_str(&html[start..end]);
            out.push_str("</div>");
            cursor = end;
        }
    }
    out.push_str(&html[cursor..]);
    out
}

/// Keep a paragraph directly before a table with that table, so a caption or
/// lead-in line never stays alone at the bottom of a page.
fn wrap_table_leads(html: &str) -> String {
    let els = top_level_elements(html);
    let mut out = String::with_capacity(html.len() + 64);
    let mut cursor = 0usize;
    let mut i = 0usize;
    while i + 1 < els.len() {
        let (ps, _, ptag) = &els[i];
        let (ns, ne, ntag) = &els[i + 1];
        if ptag == "p" && ntag == "div" && html[*ns..*ne].starts_with("<div class=\"table-block\">") {
            out.push_str(&html[cursor..*ps]);
            out.push_str("<div class=\"keep-block\">");
            out.push_str(&html[*ps..*ne]);
            out.push_str("</div>");
            cursor = *ne;
            i += 2;
        } else {
            i += 1;
        }
    }
    out.push_str(&html[cursor..]);
    out
}

fn tag_with_class(open_tag: &str, class: &str) -> String {
    let body = open_tag.strip_suffix('>').unwrap_or(open_tag);
    format!("{body} class=\"{class}\">")
}

fn ordered_start(open_tag: &str) -> Option<i64> {
    for quote in ['"', '\''] {
        let needle = "start=";
        if let Some(p) = open_tag.find(needle) {
            let rest = &open_tag[p + needle.len()..];
            if rest.starts_with(quote) {
                let inner = &rest[1..];
                if let Some(end) = inner.find(quote) {
                    if let Ok(n) = inner[..end].parse::<i64>() {
                        return Some(n);
                    }
                }
            }
        }
    }
    None
}

fn with_ordered_start(open_tag: &str, start: i64) -> String {
    for quote in ['"', '\''] {
        let needle = "start=";
        if let Some(p) = open_tag.find(needle) {
            let rest = &open_tag[p + needle.len()..];
            if rest.starts_with(quote) {
                let inner = &rest[1..];
                if let Some(end) = inner.find(quote) {
                    if inner[..end].parse::<i64>().is_ok() {
                        let after = p + needle.len() + 1 + end + 1;
                        return format!("{}start={quote}{start}{quote}{}", &open_tag[..p], &open_tag[after..]);
                    }
                }
            }
        }
    }
    let body = open_tag.strip_suffix('>').unwrap_or(open_tag);
    format!("{body} start=\"{start}\">")
}

/// Split a top-level `<ul>`/`<ol>` after its first direct `<li>`. The first
/// part stays with the heading; the rest continues on the next page if needed,
/// so a long list does not move as a whole and leave half a page empty.
fn split_list_after_first_item(html: &str) -> Option<(String, String)> {
    let close = if html.starts_with("<ul") {
        "</ul>"
    } else if html.starts_with("<ol") {
        "</ol>"
    } else {
        return None;
    };
    if !html.ends_with(close) {
        return None;
    }
    let open_end = html.find('>')?;
    let open_tag = &html[..=open_end];
    let inner = &html[open_end + 1..html.len() - close.len()];
    let b = inner.as_bytes();
    let mut pos = 0usize;
    let start = loop {
        let rel = inner[pos..].find("<li")?;
        let p = pos + rel;
        if matches!(b.get(p + 3), Some(b'>' | b' ' | b'\t' | b'\r' | b'\n')) {
            break p;
        }
        pos = p + 3;
    };
    let mut i = start;
    let mut depth = 0usize;
    let mut li_end = None;
    while i < b.len() {
        if b[i..].starts_with(b"</li>") {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                li_end = Some(i + 5);
                break;
            }
            i += 5;
        } else if b[i..].starts_with(b"<li")
            && matches!(b.get(i + 3), Some(b'>' | b' ' | b'\t' | b'\r' | b'\n'))
        {
            depth += 1;
            i += 3;
        } else {
            i += 1;
        }
    }
    let li_end = li_end?;
    let prefix = &inner[..start];
    let first_li = &inner[start..li_end];
    let rest = &inner[li_end..];
    if rest.trim().is_empty() {
        return None;
    }
    let first_html = format!("{}{prefix}{first_li}{close}", tag_with_class(open_tag, "list-head"));
    let rest_open = if html.starts_with("<ol") {
        let start = ordered_start(open_tag).map(|n| n + 1).unwrap_or(2);
        let tagged = with_ordered_start(open_tag, start);
        tag_with_class(&tagged, "list-continue")
    } else {
        tag_with_class(open_tag, "list-continue")
    };
    let rest_html = format!("{rest_open}{rest}{close}");
    Some((first_html, rest_html))
}

/// Wrap each heading (or run of consecutive headings) with the next top-level
/// block in `<div class="keep-block">`, so WebKit never leaves a heading alone
/// at the bottom of a page. A following list keeps only its first item with
/// the heading; the rest stays breakable. Keeps all original bytes otherwise
/// identical.
fn wrap_headings(html: &str) -> String {
    let els = top_level_elements(html);
    let mut out = String::with_capacity(html.len() + 128);
    let mut cursor = 0usize;
    let mut i = 0usize;
    while i < els.len() {
        if !is_heading_tag(&els[i].2) {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < els.len() && is_heading_tag(&els[j].2) {
            j += 1;
        }
        let next = if j < els.len() && els[j].2 != "hr" { Some(els[j].clone()) } else { None };
        let group_start = els[i].0;
        let heading_end = els[j - 1].1;
        out.push_str(&html[cursor..group_start]);
        out.push_str("<div class=\"keep-block\">");
        out.push_str(&html[group_start..heading_end]);
        match next {
            Some((ns, ne, tag)) if tag == "ul" || tag == "ol" => {
                if let Some((first, rest)) = split_list_after_first_item(&html[ns..ne]) {
                    out.push_str(&first);
                    out.push_str("</div>");
                    out.push_str(&rest);
                } else {
                    out.push_str(&html[ns..ne]);
                    out.push_str("</div>");
                }
                cursor = ne;
                i = j + 1;
            }
            Some((ns, ne, _)) => {
                out.push_str(&html[ns..ne]);
                out.push_str("</div>");
                cursor = ne;
                i = j + 1;
            }
            None => {
                out.push_str("</div>");
                cursor = heading_end;
                i = j;
            }
        }
    }
    out.push_str(&html[cursor..]);
    out
}

/// Remove a leading YAML frontmatter block (properties such as `tags`). It is
/// metadata, not note text, and must not appear in the exported PDF.
fn strip_frontmatter(content: &str) -> &str {
    let Some(first_end) = content.find('\n') else { return content; };
    if content[..first_end].trim_end_matches('\r').trim_end() != "---" {
        return content;
    }
    let mut offset = first_end + 1;
    let mut looks_yaml = false;
    for line in content[offset..].split_inclusive('\n') {
        offset += line.len();
        let raw = line.trim_end_matches(['\r', '\n']);
        let t = raw.trim_end();
        if t == "---" || t == "..." {
            return if looks_yaml { &content[offset..] } else { content };
        }
        let trimmed = raw.trim_start();
        if !looks_yaml && !trimmed.is_empty() && !trimmed.starts_with('#') && !raw.starts_with([' ', '\t', '-']) {
            if let Some(colon) = raw.find(':') {
                let key = raw[..colon].trim();
                if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' ')) {
                    looks_yaml = true;
                }
            }
        }
    }
    content
}

/// Render only the document body HTML (without <html>/<style>/scripts), with
/// the link marks that `pdflinks` turns into PDF annotations.
pub fn render_body(content: &str, include_title: bool, title: &str, img: &mut dyn FnMut(&str) -> Option<String>) -> (String, Vec<Mark>) {
    let content = strip_frontmatter(content);
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES | Options::ENABLE_MATH);
    opts.insert(Options::ENABLE_FOOTNOTES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS);
    let norm = normalize_nested_ordered(content);
    let raw: Vec<Event> = Parser::new_ext(&norm, opts).collect();
    // pulldown splits `![[pic.png]]` / `[[note]]` brackets into separate text
    // events; coalesce adjacent text so wikilink embeds stay one token.
    let mut evs: Vec<Event> = Vec::with_capacity(raw.len());
    let mut buf = String::new();
    for ev in raw {
        match ev {
            Event::Text(t) => buf.push_str(&t),
            other => {
                if !buf.is_empty() {
                    evs.push(Event::Text(std::mem::take(&mut buf).into()));
                }
                evs.push(other);
            }
        }
    }
    if !buf.is_empty() {
        evs.push(Event::Text(buf.into()));
    }
    let mut ctx = RenderCtx {
        img,
        refs: HashMap::new(),
        order: Vec::new(),
        defs: HashMap::new(),
        marks: Vec::new(),
        ids: HashMap::new(),
        pending: Vec::new(),
    };
    let mut body = String::new();
    if include_title {
        body.push_str(&format!("<h1>{}</h1>", esc(title)));
    }
    body.push_str(&render_events(&evs, &mut ctx));
    if !ctx.order.is_empty() {
        body.push_str("<div class=\"footnotes\"><hr>");
        let order = ctx.order.clone();
        for label in order {
            let n = *ctx.refs.get(&label).unwrap_or(&1);
            let def = ctx.defs.remove(&label).unwrap_or_default();
            let back_style = ctx.link_mark(None, Some(format!("fnref-{n}")), None);
            let back = format!("<a class=\"fn-back\" href=\"#fnref-{n}\"{back_style}>&#8617;&#65038;</a>");
            let def = if def.starts_with("<p>") && def.ends_with("</p>") && def.matches("<p>").count() == 1 {
                format!("{}{}</p>", &def[..def.len() - 4], back)
            } else {
                format!("{def}{back}")
            };
            let style = ctx.target_mark(&format!("fn-{n}"));
            body.push_str(&format!(
                "<div class=\"footnote\" id=\"fn-{n}\"{style}><span class=\"fn-num\">{n}</span><span class=\"fn-body\">{def}</span></div>"
            ));
        }
        body.push_str("</div>");
    }
    let mut marks = ctx.marks;
    for (i, target) in &ctx.pending {
        if let Some(&to) = ctx.ids.get(target) {
            if to != *i {
                marks[*i].to = Some(to);
            }
        }
    }
    (body, marks)
}

/// User-selectable print options. Defaults reproduce the stock export.
#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    pub include_title: bool,
    pub scale: u32,
    pub body_pad: u32,
    pub font_size: u32,
    pub keep_headings: bool,
    pub neutral_colors: bool,
    /// Settings › Security › Mermaid effective value. Off leaves ```mermaid
    /// fences as plain code and does not inline the vendored Mermaid script.
    pub mermaid: bool,
    /// Center Mermaid diagrams in the page column instead of left-aligning
    /// them.
    pub mermaid_center: bool,
    /// Appearance › Accent color as RGB, for gantt bars when neutral colors
    /// are off.
    pub accent: [u8; 3],
}

/// The app's default accent (style.css --accent-h/-s/-l: 258, 88%, 66%).
pub const DEFAULT_ACCENT: [u8; 3] = [0x8a, 0x5c, 0xf5];

/// Parse an appearance.json accent value ("#rgb" or "#rrggbb", any case).
pub fn parse_accent(raw: &str) -> Option<[u8; 3]> {
    let hex = raw.trim().strip_prefix('#')?;
    let full: String = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 => hex.to_string(),
        _ => return None,
    };
    if !full.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&full[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions {
            include_title: true,
            scale: 100,
            body_pad: 32,
            font_size: 14,
            keep_headings: true,
            neutral_colors: false,
            mermaid: true,
            mermaid_center: false,
            accent: DEFAULT_ACCENT,
        }
    }
}

/// Bottom page margin, in millimetres: the GTK page margin plus the body
/// column's bottom inset (or a small reserved strip for the page-number
/// footer when the margin is None). The print job uses this as its bottom
/// print margin and the document has no CSS bottom padding, so every page,
/// the last one included, ends at the same height. WebKitGTK writes 0.8pt per
/// layout CSS px and the inset is scaled by K.
pub fn footer_margin_mm(margin_mm: f64, body_pad: u32, page_numbers: bool) -> f64 {
    let pad_pt = if body_pad == 0 {
        if page_numbers { 24.0 * 0.8 } else { 0.0 }
    } else {
        body_pad as f64 * K * 0.8
    };
    margin_mm + pad_pt * 25.4 / 72.0
}

/// Top page margin: the GTK page margin plus the body top padding. WebKitGTK
/// does not repeat the HTML top padding after a page break, so putting it in
/// the page margin keeps the first line of every page at the same distance
/// from the paper edge. Normal (27.75pt margin + 32 layout px * 0.8pt = 24pt)
/// starts the content column at 51.75pt on every page.
pub fn top_margin_mm(margin_mm: f64, body_pad: u32) -> f64 {
    margin_mm + body_pad as f64 * K * 0.8 * 25.4 / 72.0
}


/// MathJax's CHTML output, plus the woff fonts it uses, are inlined into the
/// print page so the hidden GTK WebView needs no base URL, file read or
/// network. Only added when the note actually holds math.
const MATHJAX_JS: &str = include_str!("../../ui/vendor/mathjax/tex-chtml-full.js");
const MATH_FONTS: &[(&str, &[u8])] = &[
    ("MathJax_AMS-Regular.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_AMS-Regular.woff")),
    ("MathJax_Calligraphic-Bold.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Calligraphic-Bold.woff")),
    ("MathJax_Calligraphic-Regular.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Calligraphic-Regular.woff")),
    ("MathJax_Fraktur-Bold.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Fraktur-Bold.woff")),
    ("MathJax_Fraktur-Regular.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Fraktur-Regular.woff")),
    ("MathJax_Main-Bold.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Main-Bold.woff")),
    ("MathJax_Main-Italic.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Main-Italic.woff")),
    ("MathJax_Main-Regular.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Main-Regular.woff")),
    ("MathJax_Math-BoldItalic.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Math-BoldItalic.woff")),
    ("MathJax_Math-Italic.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Math-Italic.woff")),
    ("MathJax_Math-Regular.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Math-Regular.woff")),
    ("MathJax_SansSerif-Bold.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_SansSerif-Bold.woff")),
    ("MathJax_SansSerif-Italic.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_SansSerif-Italic.woff")),
    ("MathJax_SansSerif-Regular.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_SansSerif-Regular.woff")),
    ("MathJax_Script-Regular.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Script-Regular.woff")),
    ("MathJax_Size1-Regular.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Size1-Regular.woff")),
    ("MathJax_Size2-Regular.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Size2-Regular.woff")),
    ("MathJax_Size3-Regular.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Size3-Regular.woff")),
    ("MathJax_Size4-Regular.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Size4-Regular.woff")),
    ("MathJax_Typewriter-Regular.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Typewriter-Regular.woff")),
    ("MathJax_Vector-Bold.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Vector-Bold.woff")),
    ("MathJax_Vector-Regular.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Vector-Regular.woff")),
    ("MathJax_Zero.woff", include_bytes!("../../ui/vendor/mathjax/output/chtml/fonts/woff-v2/MathJax_Zero.woff")),
];

fn math_fonts_js() -> String {
    static CACHE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let mut s = String::from("{");
            for (i, (name, bytes)) in MATH_FONTS.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                s.push('"');
                s.push_str(name);
                s.push_str("\":\"data:font/woff;base64,");
                s.push_str(&crate::vaultfs::b64_encode(bytes));
                s.push('"');
            }
            s.push('}');
            s
        })
        .clone()
}

const MATH_READY_JS: &str = r#"<script>window.MathJax = { startup: { typeset: false }, options: { enableMenu: false, enableAssistiveMml: false }, tex: { packages: { "[-]": ["require"] } }, chtml: { fontURL: "MJXFONTS" } };</script><script>__MJX__</script><script>(function(){
var FONTS=__FONTS__;
var OKCLS=/^(mjx-|MJX-|TEX-|MathJax$)/, BADCSS=/^(position|top|left|right|bottom|inset.*|z-index|transform.*|translate|rotate|scale|perspective.*|filter|backdrop-filter|clip-path|mask.*|content|cursor|pointer-events|behavior|-webkit-.*)$/i, DROP=/^(id|href|xlink:href|src|srcset|srcdoc|action|formaction|on.*)$/i;
/* Keep MathJax output in the same box as the page formula: the same policy
   as ui/mathview.js (DROP attributes, allow only mjx- classes, drop layout
   escaping style properties and external url()). */
function clean(root){
  var as=root.querySelectorAll('a');
  for(var i=0;i<as.length;i++){
    var a=as[i], par=a.parentNode;
    if(!par) continue;
    while(a.firstChild) par.insertBefore(a.firstChild,a);
    par.removeChild(a);
  }
  var all=[root].concat(Array.prototype.slice.call(root.querySelectorAll('*')));
  for(var j=0;j<all.length;j++){
    var e=all[j], attrs=Array.prototype.slice.call(e.attributes||[]);
    for(var k=0;k<attrs.length;k++){
      var n=attrs[k].name, v=attrs[k].value;
      if(DROP.test(n)){ e.removeAttribute(n); continue; }
      if(/^data-/i.test(n)&&!/^data-mjx-/i.test(n)){ e.removeAttribute(n); continue; }
      if(n==='class'){
        var kept=[];
        var tok=String(v).split(/\s+/);
        for(var t=0;t<tok.length;t++) if(tok[t]&&OKCLS.test(tok[t])) kept.push(tok[t]);
        if(kept.length) e.setAttribute('class',kept.join(' ')); else e.removeAttribute('class');
      }
    }
    var st=e.style;
    if(st&&st.length){
      var props=[];
      for(var p=0;p<st.length;p++) props.push(st[p]);
      for(var q=0;q<props.length;q++){
        if(BADCSS.test(props[q])||/url\(|expression\(|image-set\(/i.test(st.getPropertyValue(props[q]))) st.removeProperty(props[q]);
      }
    }
  }
  return root;
}
function unq(s){
  s=String(s).trim();
  if(s.length<2) return null;
  var q=s.charAt(0);
  if(q!=='\"'&&q!=="'") return null;
  var out='',i=1;
  while(i<s.length){
    var ch=s.charAt(i);
    if(ch===q) return out;
    if(ch==='\\'){
      i++;
      var hex='';
      while(i<s.length&&hex.length<6&&/[0-9a-fA-F]/.test(s.charAt(i))){hex+=s.charAt(i);i++;}
      if(hex){
        if(i<s.length&&/\s/.test(s.charAt(i))) i++;
        var cp=parseInt(hex,16);
        if(cp>0&&cp<=0x10FFFF) out+=String.fromCodePoint?String.fromCodePoint(cp):String.fromCharCode(cp);
        continue;
      }
      if(i<s.length){out+=s.charAt(i);i++;}
      continue;
    }
    out+=ch;i++;
  }
  return null;
}
var VEXT={'\u23AA':[[384,504]],'\u239C':[[291,417]],'\u239F':[[457,583]],'\u23A2':[[319,403]],'\u23A5':[[263,347]],'\u2223':[[145,188]],'\u2225':[[145,188],[367,410]],'\u23D0':[[312,355]],'\u2016':[[257,300],[478,521]],'\uE000':[[702,742]]};
var HEXT={'\u2013':[[248,285]],'\u2212':[[230,270]],'\uE154':[[0,120]],'\u003D':[[133,173],[327,367]],'\u2261':[[36,76],[230,270],[424,464]],'\u00AF':[[544,590]]};
function fixMath(){
  var Z=1,S=1,page=document.querySelector('.export-doc');
  if(page){
    var probe=document.createElement('span');
    probe.style.cssText='position:absolute;left:0;top:0;width:100px;height:1px;font-size:16px;padding:0;border:0;margin:0;visibility:hidden;';
    page.appendChild(probe);
    var rw=probe.getBoundingClientRect().width,fs16=parseFloat(getComputedStyle(probe).fontSize)||16;
    page.removeChild(probe);
    if(rw>0) Z=rw/100;
    if(fs16>0) S=fs16/16;
  }
  var style=document.getElementById('os-mjx-fix');
  if(!style){
    style=document.createElement('style');
    style.id='os-mjx-fix';
    style.textContent='mjx-c.os-mjx-t::before{content:none!important}mjx-c.os-mjx-x::before{visibility:hidden!important}mjx-c.os-mjx-x{transform:none!important}';
    document.head.appendChild(style);
  }
  var list=document.querySelectorAll('mjx-c'),work=[];
  for(var i=0;i<list.length;i++){
    var c=list[i];
    if(c.classList.contains('os-mjx-t')||c.classList.contains('os-mjx-x')) continue;
    var p=c.parentNode,pcs=getComputedStyle(c,'::before');
    var ch=unq(pcs.content);
    if(!ch) continue;
    if(p&&p.tagName==='MJX-EXT'){
      var st=p.parentNode;
      if(!st) continue;
      var r=p.getBoundingClientRect();
      var pr={left:r.left/Z,top:r.top/Z,width:r.width/Z,height:r.height/Z};
      var ccs=getComputedStyle(c);
      var fs=(parseFloat(ccs.fontSize)||0)/S;
      var ecs=getComputedStyle(p);
      var bt=(parseFloat(ecs.borderTopWidth)||0)/S,bb=(parseFloat(ecs.borderBottomWidth)||0)/S,bl=(parseFloat(ecs.borderLeftWidth)||0)/S,br=(parseFloat(ecs.borderRightWidth)||0)/S;
      if(st.tagName==='MJX-STRETCHY-V'){
        var vm=VEXT[ch];
        if(!vm) continue;
        work.push({k:'v',c:c,p:p,st:st,fs:fs,vm:vm,px:pr.left+bl,py:pr.top+bt,h:pr.height-bt-bb});
      } else if(st.tagName==='MJX-STRETCHY-H'){
        var hm=HEXT[ch];
        if(!hm) continue;
        var ew=pr.width-bl-br;
        var pt=(parseFloat(pcs.paddingTop)||0)/S;
        var ptl=Math.floor(pt*64)/64;
        var baseline=Math.round(pr.top+ptl);
        var hi=-1e9,lo=1e9;
        for(var m=0;m<hm.length;m++){ if(hm[m][1]>hi) hi=hm[m][1]; if(hm[m][0]<lo) lo=hm[m][0]; }
        work.push({k:'h',c:c,p:p,st:st,ew:ew,px:pr.left+bl,py:pr.top+bt,baseline:baseline,top:baseline-(hi/1000)*fs,bot:baseline-(lo/1000)*fs,hm:hm,fs:fs});
      }
      continue;
    }
    work.push({k:'n',c:c,ch:ch,pl:(parseFloat(pcs.paddingLeft)||0)/S,pt:(parseFloat(pcs.paddingTop)||0)/S,pb:(parseFloat(pcs.paddingBottom)||0)/S});
  }
  var NS='http://www.w3.org/2000/svg';
  function addSvg(parent, px, py, rminx, rminy, rmaxx, rmaxy, rects){
    // integer root box in page coordinates so WebKit does not snap it
    var rx=Math.floor(rminx), ry=Math.floor(rminy);
    var rw=Math.max(1,Math.ceil(rmaxx)-rx), rh=Math.max(1,Math.ceil(rmaxy)-ry);
    var s=document.createElementNS(NS,'svg');
    s.setAttribute('viewBox','0 0 '+rw+' '+rh);
    s.setAttribute('preserveAspectRatio','none');
    s.style.cssText='position:absolute;display:block;overflow:visible;left:'+(rx-px)+'px;top:'+(ry-py)+'px;width:'+rw+'px;height:'+rh+'px;';
    for(var j=0;j<rects.length;j++){
      var r=rects[j],el=document.createElementNS(NS,'rect');
      el.setAttribute('x',r[0]-rx);el.setAttribute('y',r[1]-ry);el.setAttribute('width',r[2]);el.setAttribute('height',r[3]);
      el.setAttribute('fill','currentColor');
      s.appendChild(el);
    }
    parent.appendChild(s);
  }
  for(var w=0;w<work.length;w++){
    var it=work[w],c=it.c;
    if(it.k==='v'){
      it.p.style.position='relative';
      c.classList.add('os-mjx-x');
      if(!(it.h>0)) continue;
      var lo=it.vm[0][0]/1000*it.fs,hi=it.vm[it.vm.length-1][1]/1000*it.fs;
      var rects=[];
      for(var k=0;k<it.vm.length;k++){
        var a=it.px+it.vm[k][0]/1000*it.fs;
        var b=it.px+it.vm[k][1]/1000*it.fs;
        rects.push([a,it.py,b-a,it.h]);
      }
      addSvg(it.p,it.px,it.py,it.px+lo,it.py,it.px+hi,it.py+it.h,rects);
    } else if(it.k==='h'){
      c.classList.add('os-mjx-x');
      it.p.style.position='relative';
      if(!(it.bot-it.top>0)||!(it.ew>0)) continue;
      var hrects=[];
      for(var q=0;q<it.hm.length;q++){
        var y0=it.baseline-(it.hm[q][1]/1000)*it.fs;
        var h0=((it.hm[q][1]-it.hm[q][0])/1000)*it.fs;
        if(h0>0) hrects.push([it.px,y0,it.ew,h0]);
      }
      if(!hrects.length) continue;
      addSvg(it.p,it.px,it.py,it.px,it.top,it.px+it.ew,it.bot,hrects);
    } else {
      c.classList.add('os-mjx-t');
      c.textContent=it.ch;
      c.style.padding=it.pt+'px 0px '+it.pb+'px '+it.pl+'px';
    }
  }
}

function typeset(){
  var M=window.MathJax;
  if(!M||!M.startup||typeof M.tex2chtml!=='function'){ document.documentElement.setAttribute('data-math-ready','1'); return false; }
  var MAX=64*1024, MAXN=5000;
  var d=M.startup.document, todo=[];
  var spans=document.querySelectorAll('span.math.math-inline, span.math.math-display');
  for(var i=0;i<spans.length;i++){
    var s=spans[i];
    if(s.closest&&s.closest('pre, code')) continue;
    if((s.textContent||'').length>MAX) continue;
    if(s.classList.contains('math-display')){
      var div=document.createElement('div');
      div.className='math math-block';
      div.textContent=s.textContent;
      var p=s.parentElement, alone=false;
      if(p&&p.tagName==='P'){
        alone=true;
        for(var q=0;q<p.childNodes.length;q++){
          var n=p.childNodes[q];
          if(n===s||n.nodeName==='BR'||(n.nodeType===3&&!n.data.trim())) continue;
          alone=false; break;
        }
      }
      if(alone&&p.parentNode) p.parentNode.replaceChild(div,p);
      else if(s.parentNode) s.parentNode.replaceChild(div,s);
      todo.push({el:div, display:true});
    } else todo.push({el:s, display:false});
  }
  for(var t=0;t<todo.length&&t<MAXN;t++){
    var it=todo[t];
    if(it.el.classList.contains('is-loaded')) continue;
    var node=null;
    try { node=M.tex2chtml(it.el.textContent,{display:it.display}); } catch(e){ continue; }
    if(!node) continue;
    clean(node);
    it.el.textContent='';
    it.el.appendChild(node);
    it.el.classList.add('is-loaded');
  }
  try { d.clear(); d.updateDocument(); } catch(e){}
  var st=document.getElementById('MJX-CHTML-styles');
  if(st&&st.textContent){
    var css=st.textContent;
    var out=css.replace(/url\("?MJXFONTS\/([^")]+)"?\)/g,function(m,name){var u=FONTS[name];return u?'url("'+u+'")':m;});
    if(out!==css) st.textContent=out;
  }
  function finish(){ try { fixMath(); } finally { document.documentElement.setAttribute('data-math-ready','1'); } }
  if(document.fonts&&document.fonts.ready){
    document.fonts.ready.then(finish,finish);
  } else finish();
  return true;
}
function runTypeset(){ try { typeset(); } catch(e){ document.documentElement.setAttribute('data-math-ready','1'); } }
var M=window.MathJax;
if(M&&M.startup&&M.startup.promise){
  M.startup.promise.then(runTypeset,runTypeset);
} else runTypeset();
})();</script>"#;

fn math_script() -> String {
    MATH_READY_JS
        .replace("__MJX__", MATHJAX_JS)
        .replace("__FONTS__", &math_fonts_js())
}

/// Mermaid is inlined only when the note has a ```mermaid fence and the
/// effective Settings › Security › Mermaid switch is on. The same locked
/// configuration and the shared SVG scrubber (ui/mermaid-scrub.js, also used
/// by ui/mermaid.js in the app) keep untrusted note text from adding HTML,
/// scripts, event handlers or external URLs to the print page.
const MERMAID_JS: &str = include_str!("../../ui/vendor/mermaid/mermaid.min.js");
const PDFMERMAID_JS: &str = include_str!("../../ui/pdfmermaid.js");
const MERMAID_SCRUB_JS: &str = include_str!("../../ui/mermaid-scrub.js");
const MERMAID_READY_JS: &str = r#"<script>__SCRUB__</script><script>__MERMAID__</script><script>__PDFMERMAID__</script><script>(function(){
var NEUTRAL=__NEUTRAL__, ACCENT='__ACCENT__';
function ready(){ document.documentElement.setAttribute('data-mermaid-ready','1'); }
try {
  var blocks=Array.prototype.slice.call(document.querySelectorAll('pre > code.language-mermaid'));
  var M=window.mermaid;
  if(!blocks.length||!M||typeof M.render!=='function'||typeof M.initialize!=='function'){ ready(); return; }
  var SCRUB=window.MermaidScrub;
  /* Print palette: the same neutral grey shapes in both modes, without node
     borders. Without neutral colors only gantt bars (the chosen accent) and
     pie slices get colour; ER entities follow the print table style in
     ui/pdfmermaid.js. */
  var page='#ffffff';
  var txt='#333333', bg='#e5e5e5', border=bg, line='#444444', plate='#f5f5f5';
  var bar=NEUTRAL?'#666666':(/^#[0-9a-fA-F]{6}$/.test(ACCENT)?ACCENT.toLowerCase():'#8a5cf5'), section=bg;
  function lum(h){var m=/^#([0-9a-fA-F]{6})$/.exec(h);if(!m)return 0;var v=m[1],c=[],i,x;for(i=0;i<3;i++){x=parseInt(v.substr(i*2,2),16)/255;c[i]=x<=0.03928?x/12.92:Math.pow((x+0.055)/1.055,2.4);}return 0.2126*c[0]+0.7152*c[1]+0.0722*c[2];}
  function ink(h){var l=lum(h);return (1.05/(l+0.05))>=((l+0.05)/0.05)?'#ffffff':'#000000';}
  var barText=ink(bar);
  var pie=NEUTRAL?['#666666','#888888','#aaaaaa','#cccccc','#777777','#999999','#bbbbbb','#dddddd','#444444','#666666','#888888','#aaaaaa']:['#086DDD','#EC7500','#5f9e6e','#9b7fc4','#e0a458','#5fb3b3','#c65f6b','#8c8c8c','#7aa6c2','#d38b5d','#86b88f','#b39bcf'];
  var font='Arial, Helvetica, sans-serif';
  var tv={darkMode:false, background:page, mainBkg:bg, primaryColor:bg, primaryTextColor:txt,
    primaryBorderColor:border, secondaryColor:bg, tertiaryColor:page, lineColor:line,
    textColor:txt, nodeTextColor:txt, titleColor:txt, edgeLabelBackground:plate,
    clusterBkg:bg, clusterBorder:border, noteBkgColor:bg, noteTextColor:txt, noteBorderColor:border,
    actorBkg:bg, actorBorder:border, actorTextColor:txt, actorLineColor:line,
    signalColor:line, signalTextColor:txt,
    labelBoxBkgColor:bg, labelBoxBorderColor:border, labelTextColor:txt, loopTextColor:txt,
    activationBkgColor:bg, activationBorderColor:border,
    stateBkg:bg, stateBorder:border, compositeBackground:bg, compositeTitleBackground:bg,
    sectionBkgColor:section, altSectionBkgColor:section, sectionBkgColor2:section,
    taskBkgColor:bar, taskBorderColor:bar, taskTextColor:barText, taskTextLightColor:barText,
    taskTextDarkColor:barText, taskTextOutsideColor:txt, activeTaskBkgColor:bar, activeTaskBorderColor:bar,
    doneTaskBkgColor:bg, doneTaskBorderColor:border, critBkgColor:bar, critBorderColor:bar,
    gridColor:border, todayLineColor:border, excludeBkgColor:page,
    pieStrokeColor:page, pieOuterStrokeColor:page, pieTitleTextColor:txt,
    pieSectionTextColor:txt, pieLegendTextColor:txt,
    attributeBackgroundColorOdd:page, attributeBackgroundColorEven:page, fontFamily:font};
  for(var pi=0;pi<12;pi++) tv['pie'+(pi+1)]=pie[pi];
  M.initialize({
    startOnLoad:false, securityLevel:'strict',
    secure:['secure','securityLevel','startOnLoad','maxTextSize','maxEdges','suppressErrorRendering','dompurifyConfig','htmlLabels','flowchart','theme','themeVariables','themeCSS','darkMode','fontFamily','altFontFamily','arrowMarkerAbsolute','legacyMathML','forceLegacyMathML','deterministicIds','deterministicIDSeed','layout','look','elk'],
    maxTextSize:50000, maxEdges:500, suppressErrorRendering:true,
    htmlLabels:false, flowchart:{htmlLabels:false}, legacyMathML:false, forceLegacyMathML:false,
    theme:'base', darkMode:false, look:'classic',
    themeVariables:tv,
    fontFamily:font, layout:'dagre', dompurifyConfig:{}
  });
  var i=0, seq=0, finished=false;
  function finish(){ if(finished) return; finished=true; ready(); }
  setTimeout(finish, 12000);
  var PDFM=window.PdfMermaid;
  function next(){
    if(i>=blocks.length){ finish(); return; }
    var code=blocks[i++], pre=code.parentNode, src=code.textContent;
    var custom=null;
    if(PDFM&&typeof PDFM.render==='function'){
      try { custom=PDFM.render(src,NEUTRAL,ACCENT); } catch(e){ custom=null; }
    }
    if(custom&&typeof custom==='object'&&typeof custom.error==='string'){
      var err=document.createElement('pre');
      err.className='mermaid-error';
      err.textContent=custom.error;
      if(pre&&pre.parentNode) pre.parentNode.replaceChild(err,pre);
      next();
      return;
    }
    if(typeof custom==='string'&&custom){
      try {
        var cw=document.createElement('div');
        cw.className='mermaid-diagram';
        cw.appendChild(SCRUB.toSvg(custom));
        if(pre&&pre.parentNode) pre.parentNode.replaceChild(cw,pre);
        next();
        return;
      } catch(e) { /* fall through to Mermaid */ }
    }
    var id='os-pdf-mermaid-'+(++seq), p;
    try { p=M.render(id,src); } catch(e){ next(); return; }
    Promise.resolve(p).then(function(r){
      if(!r||!r.svg) throw new Error('Mermaid produced no SVG');
      var wrap=document.createElement('div');
      wrap.className='mermaid-diagram';
      wrap.appendChild(SCRUB.toSvg(r.svg));
      if(pre&&pre.parentNode) pre.parentNode.replaceChild(wrap,pre);
    }).catch(function(){
      /* leave the original code block in the PDF */
    }).then(function(){
      next();
    });
  }
  next();
} catch(e){ ready(); }
})();</script>"#;

fn mermaid_script(neutral: bool, accent: [u8; 3]) -> String {
    let accent_hex = format!("#{:02x}{:02x}{:02x}", accent[0], accent[1], accent[2]);
    MERMAID_READY_JS
        .replace("__NEUTRAL__", if neutral { "true" } else { "false" })
        .replace("__ACCENT__", &accent_hex)
        .replace("__SCRUB__", MERMAID_SCRUB_JS)
        .replace("__PDFMERMAID__", PDFMERMAID_JS)
        .replace("__MERMAID__", MERMAID_JS)
}

/// Full standalone HTML for the print webview, with its link marks, using the
/// explicit print options.
pub fn render_html_with(content: &str, title: &str, img: &mut dyn FnMut(&str) -> Option<String>, opts: &RenderOptions) -> Rendered {
    let (body, marks) = render_body(content, opts.include_title, title, img);
    // WebKitGTK's break-after: avoid alone can leave a heading alone at the
    // bottom of a page when the next block fits on no part of it. Keeping the
    // heading (or heading run) and its following block in one unbreakable
    // wrapper moves them together, like the reference export.
    let body = wrap_tables(&body);
    let body = wrap_table_leads(&body);
    let body = if opts.keep_headings { wrap_headings(&body) } else { body };
    let scale = opts.scale.clamp(10, 200);
    let zoom_css = if scale != 100 {
        format!(".export-doc {{ zoom: {:.2}; }}", scale as f64 / 100.0)
    } else {
        String::new()
    };
    let font_size = opts.font_size.clamp(8, 24);
    let base_css = format!("html {{ font-size: {:.6}px; }}", font_size as f64 * K);
    let mut doc_class = String::from("export-doc");
    if opts.keep_headings {
        doc_class.push_str(" keep-headings");
    }
    if opts.neutral_colors {
        doc_class.push_str(" neutral-colors");
    }
    if opts.mermaid_center {
        doc_class.push_str(" center-mermaid");
    }
    // Horizontal padding is equal on both sides. The page column margins are
    // the GTK page margins plus this horizontal body padding (27.75pt + 32
    // layout px * K * 0.8 = 51.75pt per side for Normal); the top and bottom
    // page gaps live only in the GTK page margins (top_margin_mm /
    // footer_margin_mm) so every page matches.
    let pad = opts.body_pad as f64 * K;
    let pad_css = format!(".export-doc {{ padding: 0 {pad:.4}px; }}");
    let prism = include_str!("../../ui/vendor/prism/prism.js");
    let prism_comp = include_str!("../../ui/vendor/prism/prism-components.js");
    let has_math = body.contains("class=\"math math-");
    let has_mermaid = opts.mermaid && body.contains("class=\"language-mermaid\"");
    let math = if has_math { math_script() } else { String::new() };
    let mermaid = if has_mermaid { mermaid_script(opts.neutral_colors, opts.accent) } else { String::new() };
    let math_ready = if has_math { "0" } else { "1" };
    let mermaid_ready = if has_mermaid { "0" } else { "1" };
    let html = format!(
        "<!doctype html><html data-math-ready=\"{}\" data-mermaid-ready=\"{}\"><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{}\"><title>{}</title><style>{}{}{}{}</style></head><body><div class=\"{}\">{}</div>{math}<script>window.Prism = {{ manual: true }};</script><script>{}</script><script>{}</script><script>(function(){{document.querySelectorAll('pre > code').forEach(function(c){{var m=/(?:^|\\s)language-([\\w-]+)/.exec(c.className);if(!m)return;var l=m[1].toLowerCase();var g=Prism.languages[l];if(!g)return;try{{c.innerHTML=Prism.highlight(c.textContent,g,l);}}catch(e){{}}}});}})();</script>{mermaid}</body></html>",
        math_ready,
        mermaid_ready,
        EXPORT_CSP,
        esc(title),
        EXPORT_CSS,
        base_css,
        pad_css,
        zoom_css,
        doc_class,
        body,
        prism,
        prism_comp
    );
    Rendered { html, marks }
}

/// Sniff an image MIME type from bytes, then the URL extension.
pub fn image_mime(bytes: &[u8], url: &str) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.windows(5).any(|w| w.eq_ignore_ascii_case(b"<svg")) {
        "image/svg+xml"
    } else {
        let u = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
        if u.ends_with(".jpg") || u.ends_with(".jpeg") {
            "image/jpeg"
        } else if u.ends_with(".gif") {
            "image/gif"
        } else if u.ends_with(".webp") {
            "image/webp"
        } else if u.ends_with(".svg") {
            "image/svg+xml"
        } else {
            "image/png"
        }
    }
}

/// F1c: an address a PDF-export image fetch must never reach — loopback,
/// RFC1918, link-local, ULA, CGNAT, unspecified, multicast/broadcast/reserved,
/// and every v4-mapped (or v4-compatible) v6 address. NAT64 (64:ff9b::/96)
/// is judged by the IPv4 address it embeds. Pure, so it is unit-tested.
pub fn ip_blocked(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    fn v4(a: std::net::Ipv4Addr) -> bool {
        let o = a.octets();
        o[0] == 0 // 0.0.0.0/8 incl. unspecified
            || o[0] == 10
            || o[0] == 127
            || (o[0] == 100 && (o[1] & 0xc0) == 64) // CGNAT 100.64/10
            || (o[0] == 169 && o[1] == 254)
            || (o[0] == 172 && (o[1] & 0xf0) == 16)
            || (o[0] == 192 && o[1] == 168)
            || o[0] >= 224 // multicast 224/4, reserved 240/4, broadcast
    }
    match ip {
        IpAddr::V4(a) => v4(a),
        IpAddr::V6(a) => {
            let s = a.segments();
            a.is_unspecified()
                || a.is_loopback()
                || (s[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
                || (s[0] & 0xffc0) == 0xfec0 // deprecated site-local fec0::/10
                || (s[0] & 0xfe00) == 0xfc00 // ULA fc00::/7
                || (s[0] & 0xff00) == 0xff00 // multicast
                || (s[..5] == [0; 5] && (s[5] == 0xffff || s[5] == 0)) // v4-mapped / v4-compatible
                || (s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] && v4(std::net::Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8)))
        }
    }
}

/// F1b/F1c per-hop URL check for an export image: https only, no URL
/// credentials, a host, and no blocked IP literal (the url crate already
/// normalises 2130706433 / 0x7f.1 / [::ffff:…] forms to typed hosts).
pub fn remote_url_check(u: &str) -> Result<url::Url, String> {
    let p = url::Url::parse(u).map_err(|_| format!("PDF image: not a URL: {u:?}"))?;
    if p.scheme() != "https" {
        return Err(format!("PDF image: refused non-https URL {u}"));
    }
    if !p.username().is_empty() || p.password().is_some() {
        return Err("PDF image: refused credentials in URL".into());
    }
    let blocked = match p.host() {
        None => return Err("PDF image: refused URL without host".into()),
        Some(url::Host::Ipv4(a)) => ip_blocked(a.into()),
        Some(url::Host::Ipv6(a)) => ip_blocked(a.into()),
        Some(url::Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            d == "localhost" || d.ends_with(".localhost")
        }
    };
    if blocked {
        return Err(format!("PDF image: refused private/local host {u}"));
    }
    Ok(p)
}

/// A redirect hop: resolve Location against the current URL and run the
/// same check, so a public https URL cannot bounce to http or a local address.
pub fn remote_redirect_hop(cur: &url::Url, location: Option<&str>) -> Result<url::Url, String> {
    let loc = location.ok_or("PDF image: redirect without Location")?;
    let next = cur.join(loc).map_err(|_| "PDF image: bad redirect".to_string())?;
    remote_url_check(next.as_str())
}

/// The address a hop actually connected to (libsoup's remote address, as
/// text). Unknown or blocked => refuse: DNS rebinding cannot pass a name
/// check and then land on a private address.
pub fn remote_connected_check(addr: Option<&str>) -> Result<(), String> {
    let a = addr.ok_or("PDF image: connected address unknown")?;
    let ip: std::net::IpAddr = a
        .parse()
        .or_else(|_| a.parse::<std::net::SocketAddr>().map(|s| s.ip()))
        .map_err(|_| format!("PDF image: unparsable connected address {a:?}"))?;
    if ip_blocked(ip) {
        return Err(format!("PDF image: refused connection to private/local address {ip}"));
    }
    Ok(())
}

/// Fetch a remote image for an explicit PDF export. Linux/libsoup 3 only.
/// Egress: https only, no URL credentials, no private/local address (URL
/// literal and the connected address, on every redirect hop),
/// timeout per I/O, whole-request deadline, byte cap while reading.
#[cfg(target_os = "linux")]
pub fn fetch_remote(url: &str, cap: u64) -> Result<Vec<u8>, String> {
    use std::time::{Duration, Instant};
    use soup::glib::translate::IntoGlib;
    use soup::prelude::*;
    crate::net_allowed("PDF export image")?;
    let mut cur = remote_url_check(url)?;
    let sess = soup::Session::new();
    sess.set_timeout(15);
    sess.set_idle_timeout(15);
    sess.set_user_agent(concat!("opensidian/", env!("CARGO_PKG_VERSION"), " pdf-export"));
    let deadline = Instant::now() + Duration::from_secs(30);
    for _ in 0..=MAX_REMOTE_REDIRECTS {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err("PDF image: timed out".into());
        }
        // Bound each blocking send/read by the whole-request deadline (libsoup
        // timeout is in whole seconds, so round up, capped at the base 15 s).
        let secs = rem.as_secs().saturating_add(u64::from(rem.subsec_nanos() > 0));
        sess.set_timeout(secs.clamp(1, 15) as u32);
        let msg = soup::Message::new("GET", cur.as_str()).map_err(|_| format!("PDF image: bad request URL {cur}"))?;
        msg.set_flags(soup::MessageFlags::NO_REDIRECT);
        // F1c: judge the address this hop actually connects to, at CONNECTED —
        // before TLS and before a single request byte — and cancel the send if
        // it is private/local (a DNS answer cannot rebind past this).
        let cancel = soup::gio::Cancellable::new();
        let refused: std::rc::Rc<std::cell::RefCell<Option<String>>> = Default::default();
        {
            let (cancel, refused) = (cancel.clone(), refused.clone());
            msg.connect_network_event(move |_, ev, io| {
                if ev != soup::gio::SocketClientEvent::Connected {
                    return;
                }
                let addr = io
                    .downcast_ref::<soup::gio::SocketConnection>()
                    .and_then(|c| c.remote_address().ok())
                    .and_then(|a| a.downcast::<soup::gio::InetSocketAddress>().ok())
                    .map(|a| a.address().to_str().to_string());
                if let Err(e) = remote_connected_check(addr.as_deref()) {
                    *refused.borrow_mut() = Some(e);
                    cancel.cancel();
                }
            });
        }
        let sent = sess.send(&msg, Some(&cancel));
        if let Some(e) = refused.borrow_mut().take() {
            return Err(e);
        }
        let stream = sent.map_err(|e| format!("PDF image: {} — {e}", cur.host_str().unwrap_or("?")))?;
        // and again on the finished message (covers a reused keep-alive connection)
        let ra = msg
            .remote_address()
            .and_then(|a| a.downcast::<soup::gio::InetSocketAddress>().ok())
            .map(|a| a.address().to_str().to_string());
        if let Err(e) = remote_connected_check(ra.as_deref()) {
            let _ = stream.close(soup::gio::Cancellable::NONE);
            return Err(e);
        }
        let code = msg.status().into_glib() as u32;
        if (300..400).contains(&code) && code != 304 {
            let loc = msg.response_headers().and_then(|h| h.one("Location")).map(|s| s.to_string());
            let _ = stream.close(soup::gio::Cancellable::NONE);
            cur = remote_redirect_hop(&cur, loc.as_deref())?;
            continue;
        }
        if code != 200 {
            let _ = stream.close(soup::gio::Cancellable::NONE);
            return Err(format!("PDF image: HTTP {code} from {}", cur.host_str().unwrap_or("?")));
        }
        let declared = msg.response_headers().map(|h| h.content_length()).unwrap_or(0);
        if declared > 0 && declared as u64 > cap {
            let _ = stream.close(soup::gio::Cancellable::NONE);
            return Err(format!("PDF image: over the {cap}-byte cap"));
        }
        let mut out = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if Instant::now() > deadline {
                return Err("PDF image: timed out".into());
            }
            let n = stream.read(&mut buf[..], soup::gio::Cancellable::NONE).map_err(|e| format!("PDF image: read: {e}"))?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
            if out.len() as u64 > cap {
                let _ = stream.close(soup::gio::Cancellable::NONE);
                return Err(format!("PDF image: larger than the {cap}-byte cap"));
            }
        }
        return Ok(out);
    }
    Err("PDF image: too many redirects".into())
}

#[cfg(not(target_os = "linux"))]
pub fn fetch_remote(_url: &str, _cap: u64) -> Result<Vec<u8>, String> {
    Err("PDF image: remote images are only fetched on Linux".into())
}

/// Find the name of GTK's file print backend ("Print to File" / "Stampa su
/// file" depending on locale) by enumerating printers on the GTK main thread.
#[cfg(target_os = "linux")]
fn file_printer_name() -> Result<String, String> {
    static FOUND: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    *FOUND.lock().unwrap() = None;
    unsafe {
        extern "C" fn cb(p: *mut std::ffi::c_void, _d: gtk::glib::ffi::gpointer) -> i32 {
            extern "C" {
                fn gtk_printer_get_name(p: *mut std::ffi::c_void) -> *const std::os::raw::c_char;
                fn gtk_printer_get_backend(p: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
                fn g_type_name_from_instance(i: *mut std::ffi::c_void) -> *const std::os::raw::c_char;
            }
            let (n, t) = unsafe {
                let n = std::ffi::CStr::from_ptr(gtk_printer_get_name(p));
                let b = gtk_printer_get_backend(p);
                let t = std::ffi::CStr::from_ptr(g_type_name_from_instance(b));
                (n.to_string_lossy().into_owned(), t.to_string_lossy().into_owned())
            };
            if t == "GtkPrintBackendFile" {
                *FOUND.lock().unwrap() = Some(n);
            }
            0
        }
        extern "C" {
            fn gtk_enumerate_printers(
                cb: extern "C" fn(*mut std::ffi::c_void, gtk::glib::ffi::gpointer) -> i32,
                d: gtk::glib::ffi::gpointer,
                destroy: Option<extern "C" fn(gtk::glib::ffi::gpointer)>,
                wait: i32,
            );
        }
        gtk_enumerate_printers(cb, std::ptr::null_mut(), None, 1);
    }
    FOUND.lock().unwrap().clone().ok_or_else(|| "PDF export: no file print backend".to_string())
}

/// F4: a private directory for the intermediate PDF the print job writes.
/// Created with mkdir (fails on an existing name, never follows a planted
/// symlink) under an unpredictable CSPRNG name, mode 0700 on unix, so no other
/// local user can read, pre-create or swap the file. Dropping the guard removes
/// the directory and everything in it, so every return path (error, `?`,
/// timeout, panic unwind) cleans up. A print job that is still running after a
/// timeout cannot recreate the file: its directory is gone.
pub struct PrivateTmpDir {
    dir: std::path::PathBuf,
}

impl PrivateTmpDir {
    pub fn new_in(base: &std::path::Path) -> std::io::Result<Self> {
        for _ in 0..8 {
            let mut b = [0u8; 8];
            crate::vaultfs::os_random(&mut b)?;
            let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
            let dir = base.join(format!("opensidian-export-{hex}"));
            let mut db = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                db.mode(0o700);
            }
            match db.create(&dir) {
                Ok(()) => return Ok(Self { dir }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "no free temp directory name"))
    }

    #[cfg(test)]
    pub fn path(&self) -> &std::path::Path {
        &self.dir
    }

    /// the one file the print job writes
    pub fn pdf(&self) -> std::path::PathBuf {
        self.dir.join("export.pdf")
    }
}

impl Drop for PrivateTmpDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Why print_via_private_tmp failed; the caller maps each kind to its
/// localized message (pdf-export-error-temp / -print / -timeout).
#[derive(Debug, PartialEq, Eq)]
pub enum PrintErr {
    Temp(String),
    Print(String),
    Timeout,
}

/// F4: run one print into a fresh PrivateTmpDir under `base` and return the
/// PDF bytes. `start` receives the target file and the completion callback and
/// must kick the print off (on the GTK main thread). The directory is removed
/// on every path: print error, unreadable file, timeout, success.
pub fn print_via_private_tmp(
    base: &std::path::Path,
    timeout: std::time::Duration,
    start: impl FnOnce(std::path::PathBuf, Box<dyn FnOnce(Result<(), String>) + Send>) -> Result<(), String>,
) -> Result<Vec<u8>, PrintErr> {
    let tmp = PrivateTmpDir::new_in(base).map_err(|e| PrintErr::Temp(format!("temp dir: {e}")))?;
    let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
    start(tmp.pdf(), Box::new(move |r| {
        let _ = tx.send(r);
    }))
    .map_err(PrintErr::Print)?;
    rx.recv_timeout(timeout).map_err(|_| PrintErr::Timeout)?.map_err(PrintErr::Print)?;
    std::fs::read(tmp.pdf()).map_err(|e| PrintErr::Temp(format!("temp file: {e}")))
    // `tmp` drops here (and on every early return above): directory removed
}

/// Readiness poll state for MathJax/Mermaid in the hidden print webview. The
/// state owns the WebView and the print starter; a timer closure holds an Rc
/// to the state, but the state holds no closure, so there is no reference
/// cycle and the WebView is released when printing starts or the cap fires.
#[cfg(target_os = "linux")]
struct ReadyPoll {
    wv: webkit2gtk::WebView,
    begin_print: std::cell::RefCell<Option<Box<dyn FnOnce()>>>,
    finished: std::rc::Rc<std::cell::RefCell<bool>>,
    ready_at: std::time::Instant,
    wait_until: std::time::Instant,
}

#[cfg(target_os = "linux")]
fn poll_ready(st: std::rc::Rc<ReadyPoll>) {
    use webkit2gtk::WebViewExt;
    let next = std::rc::Rc::clone(&st);
    let finished = st.finished.clone();
    #[allow(deprecated)]
    st.wv.run_javascript(
        "(function(){var d=document.documentElement;return !!(d&&d.getAttribute('data-math-ready')==='1'&&d.getAttribute('data-mermaid-ready')==='1');})()",
        None::<&webkit2gtk::gio::Cancellable>,
        move |res| {
            if *finished.borrow() {
                return;
            }
            let ready = res
                .ok()
                .and_then(|r| r.js_value())
                .map(|v| {
                    use javascriptcore::ValueExt;
                    v.to_boolean()
                })
                .unwrap_or(false);
            let now = std::time::Instant::now();
            if (ready && now >= next.ready_at) || now >= next.wait_until {
                if let Some(f) = next.begin_print.borrow_mut().take() {
                    f();
                }
                return;
            }
            let again = std::rc::Rc::clone(&next);
            gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(80), move || poll_ready(again));
        },
    );
}

/// Start a WebKit print job to `out_pdf`. Must be called on the GTK main
/// thread (Tauri's `run_on_main_thread`). `done` is called once with the
/// result; the hidden webview is destroyed afterwards.
#[cfg(target_os = "linux")]
pub fn start_print_on_main(
    html: String,
    out_pdf: std::path::PathBuf,
    paper: &'static str,
    landscape: bool,
    top_margin_mm: f64,
    margin_mm: f64,
    bottom_margin_mm: f64,
    done: Box<dyn FnOnce(Result<(), String>)>,
) {
    use gtk::prelude::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use webkit2gtk::{PrintOperationExt, WebViewExt};

    let done_slot: Rc<RefCell<Option<Box<dyn FnOnce(Result<(), String>)>>>> = Rc::new(RefCell::new(Some(done)));
    let finish = {
        let done_slot = done_slot.clone();
        move |res: Result<(), String>| {
            if let Some(cb) = done_slot.borrow_mut().take() {
                cb(res);
            }
        }
    };

    let printer = match file_printer_name() {
        Ok(p) => p,
        Err(e) => {
            finish(Err(e));
            return;
        }
    };
    let out_uri = match url::Url::from_file_path(&out_pdf) {
        Ok(u) => u.to_string(),
        Err(_) => {
            finish(Err("PDF export: bad output path".into()));
            return;
        }
    };

    let win = gtk::Window::new(gtk::WindowType::Toplevel);
    win.set_decorated(false);
    win.set_default_size(794, 1123);
    let wv = webkit2gtk::WebView::new();
    win.add(&wv);
    win.show_all();
    win.set_visible(false);

    let loaded = Rc::new(RefCell::new(false));
    let hold: Rc<RefCell<Option<(gtk::Window, webkit2gtk::PrintOperation)>>> = Rc::new(RefCell::new(None));
    let finished_once = Rc::new(RefCell::new(false));
    let timeout_win = win.clone();
    let timeout_hold = hold.clone();
    let timeout_done = done_slot.clone();
    let timeout_flag = finished_once.clone();
    gtk::glib::timeout_add_seconds_local_once(25, move || {
        if let Some(cb) = timeout_done.borrow_mut().take() {
            timeout_flag.replace(true);
            let _ = timeout_hold.borrow_mut().take();
            timeout_win.close();
            cb(Err("PDF export: timed out while printing".into()));
        }
    });

    {
        let loaded = loaded.clone();
        let hold = hold.clone();
        let done_slot = done_slot.clone();
        let finished_once = finished_once.clone();
        let printer = printer.clone();
        let out_uri = out_uri.clone();
        let win_weak = win.downgrade();
        wv.connect_load_changed(move |wv, ev| {
            use webkit2gtk::LoadEvent;
            if ev != LoadEvent::Finished || loaded.replace(true) {
                return;
            }
            let Some(win_print) = win_weak.upgrade() else { return; };
            let wv_poll = wv.clone();
            let wv_print = wv.clone();
            let hold_print = hold.clone();
            let done_print = done_slot.clone();
            let finished_print = finished_once.clone();
            let finished_poll = finished_once.clone();
            let printer_print = printer.clone();
            let out_uri_print = out_uri.clone();
            // MathJax and Mermaid finish asynchronously in the hidden webview.
            // Wait for both readiness attributes (or the cap) before printing.
            let begin_print: Box<dyn FnOnce()> = Box::new(move || {
                if *finished_print.borrow() {
                    return;
                }
                let op = webkit2gtk::PrintOperation::new(&wv_print);
                let ps = gtk::PrintSettings::new();
                ps.set("output-format", Some("pdf"));
                ps.set("printer", Some(printer_print.as_str()));
                ps.set("output-uri", Some(out_uri_print.as_str()));
                if landscape {
                    ps.set("orientation", Some("landscape"));
                }
                op.set_print_settings(&ps);
                let setup = gtk::PageSetup::new();
                let psize = if paper == "iso_a4" {
                    // Match the reference page box exactly (595.92 x 842.88 pt).
                    gtk::PaperSize::new_custom("opensidian-a4", "A4", 595.92, 842.88, gtk::Unit::Points)
                } else {
                    gtk::PaperSize::new(Some(paper))
                };
                setup.set_paper_size(&psize);
                if landscape {
                    setup.set_orientation(gtk::PageOrientation::Landscape);
                } else {
                    setup.set_orientation(gtk::PageOrientation::Portrait);
                }
                setup.set_top_margin(top_margin_mm, gtk::Unit::Mm);
                setup.set_bottom_margin(bottom_margin_mm, gtk::Unit::Mm);
                setup.set_left_margin(margin_mm, gtk::Unit::Mm);
                setup.set_right_margin(margin_mm, gtk::Unit::Mm);
                op.set_page_setup(&setup);
                {
                    let done_slot = done_print.clone();
                    let finished_once = finished_print.clone();
                    let win = win_print.clone();
                    let hold = hold_print.clone();
                    op.connect_finished(move |_| {
                        if !finished_once.replace(true) {
                            win.close();
                            let _ = hold.borrow_mut().take();
                            if let Some(cb) = done_slot.borrow_mut().take() {
                                cb(Ok(()));
                            }
                        }
                    });
                }
                {
                    let done_slot = done_print.clone();
                    let finished_once = finished_print.clone();
                    let win = win_print.clone();
                    let hold = hold_print.clone();
                    op.connect_failed(move |_, e| {
                        if !finished_once.replace(true) {
                            win.close();
                            let _ = hold.borrow_mut().take();
                            if let Some(cb) = done_slot.borrow_mut().take() {
                                cb(Err(format!("PDF export: print failed: {e}")));
                            }
                        }
                    });
                }
                *hold_print.borrow_mut() = Some((win_print, op.clone()));
                op.print();
            });
            let ready_at = std::time::Instant::now() + std::time::Duration::from_millis(200);
            let wait_until = std::time::Instant::now() + std::time::Duration::from_secs(12);
            let poll = Rc::new(ReadyPoll {
                wv: wv_poll,
                begin_print: RefCell::new(Some(begin_print)),
                finished: finished_poll,
                ready_at,
                wait_until,
            });
            poll_ready(poll);
        });
    }
    {
        let done_slot = done_slot.clone();
        let finished_once = finished_once.clone();
        let win_failed = win.downgrade();
        let hold_failed = hold.clone();
        wv.connect_load_failed(move |_, _ev, _uri, err| {
            if !finished_once.replace(true) {
                let _ = hold_failed.borrow_mut().take();
                if let Some(w) = win_failed.upgrade() {
                    w.close();
                }
                if let Some(cb) = done_slot.borrow_mut().take() {
                    cb(Err(format!("PDF export: webview load failed: {err}")));
                }
            }
            false
        });
    }
    wv.load_html(&html, None);
}

#[cfg(not(target_os = "linux"))]
pub fn start_print_on_main(
    _html: String,
    _out_pdf: std::path::PathBuf,
    _paper: &'static str,
    _landscape: bool,
    _top_margin_mm: f64,
    _margin_mm: f64,
    _bottom_margin_mm: f64,
    done: Box<dyn FnOnce(Result<(), String>)>,
) {
    done(Err("PDF export is not available on this platform".into()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_body_handles_markdown_features() {
        let md = "# T\n\n- [x] done\n- [ ] todo\n\n| A | B |\n|:-|-:|\n| 1 | 2 |\n\n```python\nprint(\"x\")\n```\n\nnote[^a]\n\n[^a]: foot text\n\n<u>u</u> <script>alert(1)</script>";
        let mut img = |_u: &str| None::<String>;
        let (h, marks) = render_body(md, false, "T", &mut img);
        assert!(h.contains("<ul>") && h.contains("</ul>"), "{h}");
        assert!(h.contains("task-item checked") && h.contains("task-item\"><span class=\"task-box unchecked\""), "{h}");
        assert!(h.contains("<table>") && h.contains("<th style=\"text-align:left\">A</th>"), "{h}");
        assert!(h.contains("<pre class=\"language-python\"><code class=\"language-python\">print"), "{h}");
        assert!(h.contains("<sup class=\"fnref\"><a href=\"#fn-1\" id=\"fnref-1\" style=\"background-color:rgba(1,0,0,0.004)\">[1]</a></sup>"), "{h}");
        assert!(h.contains("class=\"footnote\" id=\"fn-1\" style=\"background-color:rgba(1,0,2,0.004)\">"), "{h}");
        assert!(h.contains("<a class=\"fn-back\" href=\"#fnref-1\" style=\"background-color:rgba(1,0,1,0.004)\">"), "{h}");
        assert!(h.contains("footnotes") && h.contains("foot text") && h.contains("&#8617;"), "{h}");
        assert!(h.contains("<u>u</u>"), "{h}");
        assert!(!h.contains("<script>"), "{h}");
        assert!(h.contains("&lt;script&gt;"), "{h}");
        assert_eq!(marks.len(), 3, "ref link, back link, footnote target: {marks:?}");
        assert_eq!(marks[0], Mark { uri: None, to: Some(2) }, "ref jumps to the footnote target");
        assert_eq!(marks[1], Mark { uri: None, to: Some(0) }, "back link jumps to the ref");
        assert_eq!(marks[2], Mark { uri: None, to: None }, "target box");
    }

    #[test]
    fn title_switch_and_image_callback() {
        let mut img = |u: &str| (u == "pic.png").then(|| "data:image/png;base64,AA==".to_string());
        let (h, _) = render_body("hello ![alt](pic.png)", true, "My Note", &mut img);
        assert!(h.starts_with("<h1>My Note</h1><p>hello <img src=\"data:image/png;base64,AA==\" alt=\"alt\">"), "{h}");
        let (h, _) = render_body("hello ![alt](missing.png)", false, "My Note", &mut img);
        assert!(!h.contains("<h1>"), "{h}");
        assert!(h.contains("<span class=\"img-alt\">alt</span>"), "{h}");
    }

    #[test]
    fn bare_urls_are_links_but_not_in_links_or_code() {
        let mut img = |_u: &str| None::<String>;
        let (h, marks) = render_body("see https://example.com. and `https://code.example` and [x](https://dest.example)", false, "t", &mut img);
        assert_eq!(h.matches("<a href=").count(), 2, "{h}");
        assert!(h.contains("<a href=\"https://example.com\" style=\"background-color:rgba(1,0,0,0.004)\">https://example.com</a>."), "{h}");
        assert!(h.contains("<code>https://code.example</code>"), "{h}");
        assert_eq!(marks.len(), 2, "{marks:?}");
        assert_eq!(marks[0].uri.as_deref(), Some("https://example.com"));
        assert_eq!(marks[1].uri.as_deref(), Some("https://dest.example"));
        assert_eq!(marks[0].to, None);
    }

    #[test]
    fn paper_margins_and_html_are_correct() {
        assert_eq!(paper_name("a4"), "iso_a4");
        assert_eq!(paper_name("Letter"), "na_letter");
        assert_eq!(paper_name("nope"), "iso_a4");
        assert_eq!(margin_setup("Normal"), ("normal", 27.75 * 25.4 / 72.0, 32));
        assert_eq!(margin_setup("none"), ("none", 0.0, 0));
        let mut img = |_u: &str| None::<String>;
        let opts = RenderOptions { include_title: true, scale: 80, body_pad: 32, ..RenderOptions::default() };
        let r = render_html_with("x", "Titolo", &mut img, &opts);
        assert!(r.html.contains("<title>Titolo</title>"));
        assert!(r.html.contains(".export-doc { zoom: 0.80; }"));
        assert!(r.html.contains("Prism.highlight"));
        assert!(r.marks.is_empty());
    }

    #[test]
    fn render_options_apply_font_flags_and_footer_space() {
        let mut img = |_u: &str| None::<String>;
        let opts = RenderOptions {
            include_title: true,
            scale: 100,
            body_pad: 0,
            font_size: 18,
            keep_headings: true,
            neutral_colors: true,
            mermaid: true,
            mermaid_center: false,
            accent: DEFAULT_ACCENT,
        };
        let r = render_html_with("# T\n\n[x](https://e.com)", "T", &mut img, &opts);
        assert!(r.html.contains("html { font-size: 16.875000px; }"), "font size scales the base: {}", r.html);
        assert!(r.html.contains("<div class=\"export-doc keep-headings neutral-colors\">"));
        assert!(r.html.contains(".export-doc.keep-headings h1"));
        assert!(r.html.contains(".export-doc.neutral-colors a { color: #000; }"));
        assert!(r.html.contains(".export-doc { padding: 0 0.0000px; }"), "page column margins live in the GTK page margins, not CSS padding: {}", r.html);

        let opts = RenderOptions {
            include_title: false,
            scale: 100,
            body_pad: 32,
            font_size: 14,
            keep_headings: false,
            neutral_colors: false,
            mermaid: true,
            mermaid_center: false,
            accent: DEFAULT_ACCENT,
        };
        let r = render_html_with("hello", "T", &mut img, &opts);
        assert!(r.html.contains("html { font-size: 13.125000px; }"), "default size matches the reference");
        assert!(r.html.contains("<div class=\"export-doc\">"), "no optional classes when off");
        assert!(!r.html.contains("<div class=\"export-doc keep-headings") && !r.html.contains("<div class=\"export-doc neutral-colors"));
        assert!(r.html.contains(".export-doc { padding: 0 30.0000px; }"), "top and bottom gaps come from the page margins: {}", r.html);
        assert!(r.html.contains(".export-doc { display: flow-root;"), "first child margin does not collapse out of the document");
        let centered = RenderOptions { mermaid_center: true, ..RenderOptions::default() };
        let rc = render_html_with("```mermaid\ngraph TD\nA-->B\n```", "T", &mut img, &centered);
        assert!(rc.html.contains("<div class=\"export-doc keep-headings center-mermaid\">"), "centered Mermaid adds its document class");
        assert!(rc.html.contains(".export-doc.center-mermaid .mermaid-diagram { text-align: center; }") && rc.html.contains(".export-doc.center-mermaid .mermaid-diagram svg { display: inline-block; }"), "centered diagrams use the centered print rules");
        assert!(r.html.contains("<div class=\"export-doc\">") && !r.html.contains("export-doc center-mermaid"), "left alignment is the default");

        let opts = RenderOptions { font_size: 99, ..RenderOptions::default() };
        let r = render_html_with("hello", "T", &mut img, &opts);
        assert!(r.html.contains("html { font-size: 22.500000px; }"), "font size clamps to 24");
        let opts = RenderOptions { font_size: 1, ..RenderOptions::default() };
        let r = render_html_with("hello", "T", &mut img, &opts);
        assert!(r.html.contains("html { font-size: 7.500000px; }"), "font size clamps to 8");
        assert!(r.html.contains("<div class=\"export-doc keep-headings\">"), "headings kept by default");
    }

    #[test]
    fn keep_headings_wraps_heading_with_next_block() {
        let mut img = |_u: &str| None::<String>;
        let md = "## Titolo\n\nParagrafo\n\n## Elenco\n\n- uno\n- due\n\n## Fine";
        let opts = RenderOptions { include_title: false, keep_headings: true, ..RenderOptions::default() };
        let r = render_html_with(md, "T", &mut img, &opts);
        assert!(
            r.html.contains("<div class=\"keep-block\"><h2>Titolo</h2><p>Paragrafo</p></div>"),
            "heading and following paragraph move together: {}",
            r.html
        );
        assert!(
            r.html.contains("<div class=\"keep-block\"><h2>Elenco</h2><ul class=\"list-head\"><li>uno</li></ul></div><ul class=\"list-continue\"><li>due</li></ul>"),
            "heading stays with the first list item and the rest can flow: {}",
            r.html
        );
        assert!(r.html.contains("<div class=\"keep-block\"><h2>Fine</h2></div>"), "trailing heading still wrapped: {}", r.html);
        assert!(r.html.contains(".keep-block { break-inside: avoid; page-break-inside: avoid; }"), "wrapper style: {}", r.html);
        let code = "## Codice\n\n```html\n<div>x</div>\n```";
        let r = render_html_with(code, "T", &mut img, &opts);
        assert!(r.html.contains("<div class=\"keep-block\"><h2>Codice</h2><pre class=\"language-html\"><code class=\"language-html\">&lt;div&gt;x&lt;/div&gt;"), "code block stays with heading");

        let opts = RenderOptions { include_title: false, keep_headings: false, ..RenderOptions::default() };
        let r = render_html_with(md, "T", &mut img, &opts);
        assert!(!r.html.contains("<div class=\"keep-block\">"), "no wrapper when headings are not kept: {}", r.html);
        assert!(!r.html.contains("<div class=\"export-doc keep-headings"), "no keep-headings class on the document");
    }

    #[test]
    fn nested_ordered_sublist_is_indented_not_inline() {
        let mut img = |_u: &str| None::<String>;
        let (h, _) = render_body("1. Uno\n2. Due\n   3. Tre\n   4. Quattro\n5. Cinque", false, "t", &mut img);
        assert!(h.contains("Due"), "{h}");
        assert!(h.contains("<ol start=\"3\"><li>Tre</li><li>Quattro</li></ol></li>"), "{h}");
        assert!(h.contains("Cinque"), "{h}");
        assert!(!h.contains("Due\n3. Tre"), "{h}");
    }

    #[test]
    fn split_list_keeps_first_item_and_ordered_numbering() {
        let ul = "<ul><li>uno<ul><li>sub</li></ul></li><li>due</li><li>tre</li></ul>";
        let (first, rest) = split_list_after_first_item(ul).unwrap();
        assert_eq!(first, "<ul class=\"list-head\"><li>uno<ul><li>sub</li></ul></li></ul>");
        assert_eq!(rest, "<ul class=\"list-continue\"><li>due</li><li>tre</li></ul>");
        let ol = "<ol start=\"3\"><li>tre</li><li>quattro</li></ol>";
        let (first, rest) = split_list_after_first_item(ol).unwrap();
        assert_eq!(first, "<ol start=\"3\" class=\"list-head\"><li>tre</li></ol>");
        assert_eq!(rest, "<ol start=\"4\" class=\"list-continue\"><li>quattro</li></ol>");
        let ol = "<ol><li>uno</li><li>due</li></ol>";
        let (first, rest) = split_list_after_first_item(ol).unwrap();
        assert_eq!(first, "<ol class=\"list-head\"><li>uno</li></ol>");
        assert_eq!(rest, "<ol start=\"2\" class=\"list-continue\"><li>due</li></ol>");
        assert!(split_list_after_first_item("<ul><li>solo</li></ul>").is_none());
        assert!(split_list_after_first_item("<p>no</p>").is_none());
    }

    #[test]
    fn tables_get_an_unbreakable_wrapper_and_lead_paragraph() {
        let mut img = |_u: &str| None::<String>;
        let md = "## Tabelle\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\nSpiegazione:\n\n| C | D |\n|---|---|\n| 3 | 4 |";
        let r = render_html_with(md, "T", &mut img, &RenderOptions::default());
        assert!(r.html.contains("<div class=\"table-block\"><table>"), "table wrapped: {}", r.html);
        assert!(r.html.contains("</table></div>"), "wrapper closed: {}", r.html);
        assert!(
            r.html.contains("<div class=\"keep-block\"><p>Spiegazione:</p><div class=\"table-block\"><table>"),
            "lead paragraph stays with the table: {}",
            r.html
        );
        assert!(r.html.contains(".table-block { break-inside: avoid; page-break-inside: avoid; }"));
        assert!(r.html.contains("table { border-collapse: separate; border-spacing: 0; width: auto; margin: 26.7px 0 26.7px; border: 0.9375px solid #e4e4e4; border-radius: 3.75px; }"), "table keeps the same gap before and after, also under a lead paragraph: {}", r.html);
        assert!(r.html.contains("tr > th:last-child, tr > td:last-child { border-right: 0; }")
            && r.html.contains("tbody > tr:last-child > th, tbody > tr:last-child > td { border-bottom: 0; }"),
            "edge cells drop the side that would double the table frame: {}", r.html);
        assert!(r.html.contains("th { font-weight: 700; text-align: left; }"), "header cells reset the browser's centered th default so the reference left-aligns header text: {}", r.html);
        assert!(r.html.contains("th, td { border: 0; border-right: 0.9375px solid #e4e4e4; border-bottom: 0.9375px solid #e4e4e4;"),
            "every th/td keeps its bottom grid line, including the header row's border above the first body row: {}", r.html);
        assert!(!r.html.contains("tr:last-child > th, tr:last-child > td { border-bottom: 0; }"),
            "the last-row reset is scoped to tbody so a lone thead row keeps its border-bottom: {}", r.html);
        assert!(!r.html.contains("border-top: 0.9375px solid #e4e4e4"), "the top edge comes from the table border, not from first-row cells, so all four sides print in one colour: {}", r.html);
        assert!(r.html.contains("table > :first-child > tr:first-child > :first-child { border-top-left-radius: 3.75px; }")
            && r.html.contains("table > :last-child > tr:last-child > :last-child { border-bottom-right-radius: 3.75px; }"),
            "table corners use the 4px reference radius like the other boxes: {}", r.html);
        let neutral = RenderOptions { neutral_colors: true, ..RenderOptions::default() };
        let rn = render_html_with(md, "T", &mut img, &neutral);
        assert!(rn.html.contains(".export-doc.neutral-colors table { border-color: #aaaaaa; }"), "neutral tables recolour the frame with the cell grid: {}", rn.html);
    }

    #[test]
    fn frontmatter_tags_are_not_exported() {
        let mut img = |_u: &str| None::<String>;
        let md = "---\ntags:\n  - materia/storia-dell-arte\n  - anno/iii-liceo\n---\n## Titolo\n\nTesto";
        let r = render_html_with(md, "T", &mut img, &RenderOptions::default());
        assert!(!r.html.contains("materia/storia-dell-arte"), "tags hidden: {}", r.html);
        assert!(!r.html.contains("tags:"), "metadata key hidden: {}", r.html);
        assert!(r.html.contains("<h2>Titolo</h2>"), "body kept: {}", r.html);
        let mut img = |_u: &str| None::<String>;
        let no_fm = render_html_with("---\n\nTesto", "T", &mut img, &RenderOptions::default());
        assert!(no_fm.html.contains("<hr>"), "a thematic break is not frontmatter");
        assert!(no_fm.html.contains("Testo"));
        let rules = render_html_with("---\n\nTesto\n\n---", "T", &mut img, &RenderOptions::default());
        assert!(rules.html.contains("Testo"), "two thematic breaks are not frontmatter: {}", rules.html);
    }

    #[test]
    fn top_margin_repeats_body_padding_on_every_page() {
        let normal = margin_setup("Normal").1;
        let top = top_margin_mm(normal, 32);
        assert!((top - (normal + 8.4667)).abs() < 0.01, "Normal top margin: {top}");
        assert!((top * 72.0 / 25.4 - 51.75).abs() < 0.01, "Normal content starts at 51.75pt on every page: {top}");
        let minimal = margin_setup("Minimal").1;
        assert!((top_margin_mm(minimal, 24) - (minimal + 6.35)).abs() < 0.01, "Minimal top margin");
        assert_eq!(top_margin_mm(0.0, 0), 0.0);
        assert!(!EXPORT_CSS.contains("padding-top"), "page 1 must not get a different top gap from later pages");
    }

    #[test]
    fn footer_margin_covers_page_margin_and_body_padding() {
        let normal = margin_setup("Normal").1;
        let m = footer_margin_mm(normal, 32, true);
        assert!((m - (normal + 8.4667)).abs() < 0.01, "Normal footer space: {m}");
        let none = footer_margin_mm(0.0, 0, true);
        assert!((none * 72.0 / 25.4 / 2.0 - 9.6).abs() < 0.01, "reserved strip for no margin: {none}");
    }

    #[test]
    fn trailing_math_does_not_add_bottom_padding_and_a_blank_page() {
        // Before the fix the document had a CSS bottom padding after the last
        // block. Content near the page bottom overflowed into an extra page,
        // and the last line sat lower than on inner pages. The bottom gap must
        // live only in the print bottom margin, for both page-number modes.
        let mut img = |_u: &str| None::<String>;
        for (pad, page_numbers) in [(32, true), (32, false), (0, true), (0, false)] {
            let opts = RenderOptions { body_pad: pad, ..RenderOptions::default() };
            let r = render_html_with("testo\n\n$$\nx=1\n$$", "T", &mut img, &opts);
            assert!(r.html.contains(".export-doc { padding: 0 ") && r.html.contains("px; }"), "all page gaps come from the GTK page margins, horizontal column padding only (pad={pad}, numbers={page_numbers})");
        }
        let r = render_html_with("testo", "T", &mut img, &RenderOptions::default());
        assert!(r.html.contains(".export-doc > :last-child"), "trailing block margin is dropped: {}", r.html);
        assert!(r.html.contains(".export-doc mjx-assistive-mml"), "MathJax hidden MathML does not print an extra page: {}", r.html);
        let normal = margin_setup("Normal").1;
        assert_eq!(footer_margin_mm(normal, 32, true), footer_margin_mm(normal, 32, false), "page numbers do not change body spacing");
    }

    #[test]
    fn neutral_blockquote_background_has_vertical_padding() {
        let i = EXPORT_CSS.find(".export-doc.neutral-colors blockquote").expect("neutral blockquote rule");
        let rule = &EXPORT_CSS[i..i + EXPORT_CSS[i..].find('}').unwrap()];
        assert!(rule.contains("background: #f5f5f5"), "{rule}");
        assert!(rule.contains("padding: 9.375px 12px 9.375px 22.5px"), "{rule}");
    }

    #[test]
    fn link_scheme_filter_allows_only_http_https_mailto() {
        for ok in ["http://a.example/x", "https://a.example", "HTTPS://A.EXAMPLE", "mailto:me@a.example"] {
            assert!(link_scheme_ok(ok), "{ok}");
        }
        for bad in [
            "javascript:app.alert(1)",
            "JavaScript:alert(1)",
            "file:///etc/passwd",
            "smb://attacker/share",
            "ms-msdt:/id",
            "data:text/html,x",
            "vbscript:x",
            "note.md",
            "folder/a b.md",
            "",
            ":nothing",
            " javascript:alert(1)",
            "java\tscript:alert(1)",
        ] {
            assert!(!link_scheme_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn non_web_link_schemes_render_as_plain_text_without_a_mark() {
        let mut img = |_u: &str| None::<String>;
        let md = "[Invoice](javascript:app.alert(1)) [pw](file:///etc/passwd) [s](smb://attacker/share) \
                  [m](ms-msdt:/id) [rel](other.md) [ok](https://ok.example) [mail](mailto:a@b.example) [top](#top)";
        let (h, marks) = render_body(md, false, "t", &mut img);
        for bad in ["javascript:", "file:", "smb:", "ms-msdt:", "other.md"] {
            assert!(!h.contains(&format!("href=\"{bad}")), "{bad} must not become a link: {h}");
            assert!(!marks.iter().any(|m| m.uri.as_deref().is_some_and(|u| u.starts_with(bad))), "{bad}: {marks:?}");
        }
        // the link text survives as plain text
        assert!(h.contains("Invoice pw s m rel <a href=\"https://ok.example\""), "{h}");
        assert_eq!(h.matches("<a href=").count(), 3, "{h}");
        assert_eq!(h.matches("</a>").count(), 3, "every opened <a> closed, no stray </a>: {h}");
        let uris: Vec<_> = marks.iter().filter_map(|m| m.uri.as_deref()).collect();
        assert_eq!(uris, ["https://ok.example", "mailto:a@b.example"], "{marks:?}");
        assert_eq!(marks.len(), 3, "two URI marks plus the #top jump: {marks:?}");
        assert_eq!(marks[2].uri, None);
    }

    fn f4_base(tag: &str) -> std::path::PathBuf {
        let base = std::env::temp_dir().join(format!("opensidian-f4-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn f4_entries(base: &std::path::Path) -> usize {
        std::fs::read_dir(base).unwrap().count()
    }

    #[test]
    fn private_tmp_dir_is_0700_unpredictable_and_removed_on_drop() {
        let base = f4_base("dir");
        let a = PrivateTmpDir::new_in(&base).unwrap();
        let b = PrivateTmpDir::new_in(&base).unwrap();
        assert_ne!(a.path(), b.path(), "fresh random name each time");
        assert_eq!(a.pdf().parent(), Some(a.path()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(a.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode & 0o077, 0, "no group/other access: {mode:o}");
            assert_eq!(mode & 0o700, 0o700, "{mode:o}");
        }
        std::fs::write(a.pdf(), b"%PDF").unwrap();
        let (pa, pb) = (a.path().to_path_buf(), b.path().to_path_buf());
        drop(a);
        drop(b);
        assert!(!pa.exists() && !pb.exists(), "dir and file removed on drop");
        assert_eq!(f4_entries(&base), 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn private_tmp_dir_never_reuses_a_planted_name() {
        // a pre-existing symlink at the target name: mkdir fails, never follows
        let base = f4_base("plant");
        let victim = base.join("victim");
        std::fs::create_dir(&victim).unwrap();
        let t = PrivateTmpDir::new_in(&base).unwrap();
        let p = t.path().to_path_buf();
        drop(t);
        std::os::unix::fs::symlink(&victim, &p).unwrap();
        assert!(std::fs::DirBuilder::new().create(&p).is_err(), "mkdir on a planted name fails");
        let t2 = PrivateTmpDir::new_in(&base).unwrap();
        assert_ne!(t2.path(), p.as_path());
        assert!(std::fs::symlink_metadata(t2.path()).unwrap().file_type().is_dir());
        drop(t2);
        assert!(victim.is_dir(), "the symlink target is untouched");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn print_via_private_tmp_cleans_up_on_success_error_and_timeout() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        let base = f4_base("print");
        // success: bytes returned, nothing left behind
        let seen = Arc::new(Mutex::new(None));
        let s = seen.clone();
        let out = print_via_private_tmp(&base, Duration::from_secs(5), |p, done| {
            std::fs::write(&p, b"%PDF-1.7 ok").unwrap();
            *s.lock().unwrap() = Some(p);
            done(Ok(()));
            Ok(())
        })
        .unwrap();
        assert_eq!(out, b"%PDF-1.7 ok");
        assert!(!seen.lock().unwrap().as_ref().unwrap().parent().unwrap().exists());
        assert_eq!(f4_entries(&base), 0, "success path");
        // print error after a partial write
        let r = print_via_private_tmp(&base, Duration::from_secs(5), |p, done| {
            std::fs::write(&p, b"%PDF partial").unwrap();
            done(Err("boom".into()));
            Ok(())
        });
        assert_eq!(r, Err(PrintErr::Print("boom".to_string())));
        assert_eq!(f4_entries(&base), 0, "print error path");
        // start itself fails
        let r = print_via_private_tmp(&base, Duration::from_secs(5), |_p, _done| Err("no main thread".to_string()));
        assert_eq!(r, Err(PrintErr::Print("no main thread".to_string())));
        assert_eq!(f4_entries(&base), 0, "start error path");
        // print reported Ok but wrote nothing
        let r = print_via_private_tmp(&base, Duration::from_secs(5), |_p, done| {
            done(Ok(()));
            Ok(())
        });
        assert!(matches!(r, Err(PrintErr::Temp(ref m)) if m.contains("temp file")), "{r:?}");
        assert_eq!(f4_entries(&base), 0, "missing file path");
        // timeout: the job keeps running (callback alive), wrote part of the
        // file, and finishes only after we gave up
        let late: Arc<Mutex<Option<(std::path::PathBuf, Box<dyn FnOnce(Result<(), String>) + Send>)>>> = Arc::new(Mutex::new(None));
        let l = late.clone();
        let r = print_via_private_tmp(&base, Duration::from_millis(50), move |p, done| {
            std::fs::write(&p, b"%PDF half").unwrap();
            *l.lock().unwrap() = Some((p, done));
            Ok(())
        });
        assert_eq!(r, Err(PrintErr::Timeout));
        assert_eq!(f4_entries(&base), 0, "timeout path: dir removed while the job still runs");
        let (p, done) = late.lock().unwrap().take().unwrap();
        assert!(std::fs::write(&p, b"%PDF late").is_err(), "a late job cannot recreate the file");
        done(Ok(()));
        assert_eq!(f4_entries(&base), 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn remote_media_off_fetches_nothing_and_renders_alt_text() {
        let calls = std::cell::Cell::new(0usize);
        let mut fetch = |_u: &str, _cap: u64| -> Result<Vec<u8>, String> {
            calls.set(calls.get() + 1);
            Ok(vec![0x89, b'P', b'N', b'G'])
        };
        let mut off = RemoteBudget::new(false);
        let mut img = |u: &str| off.fetch(u, &mut fetch).map(|b| format!("data:image/png;base64,{}", b.len()));
        let r = render_html_with("![logo](https://example.com/a.png) ![x](http://127.0.0.1/b.png)", "T", &mut img, &RenderOptions::default());
        assert_eq!(calls.get(), 0, "remoteMedia off must not call the fetcher");
        assert!(r.html.contains("<span class=\"img-alt\">logo</span>") && r.html.contains("<span class=\"img-alt\">x</span>"), "{}", r.html);
        assert!(!r.html.contains("<img"), "{}", r.html);
        // on: the same note does reach the fetcher
        let mut on = RemoteBudget::new(true);
        assert!(on.fetch("https://example.com/a.png", &mut fetch).is_some());
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn remote_image_count_and_total_byte_caps_per_export() {
        // count cap: only MAX_REMOTE_IMAGES fetch attempts, failures included
        let calls = std::cell::Cell::new(0usize);
        let mut fetch_small = |_u: &str, _cap: u64| -> Result<Vec<u8>, String> {
            calls.set(calls.get() + 1);
            if calls.get() % 2 == 0 { Err("boom".into()) } else { Ok(vec![1u8; 10]) }
        };
        let mut b = RemoteBudget::new(true);
        for i in 0..MAX_REMOTE_IMAGES + 20 {
            let _ = b.fetch(&format!("https://h/{i}.png"), &mut fetch_small);
        }
        assert_eq!(calls.get(), MAX_REMOTE_IMAGES);
        // total cap: every fetch fills its cap; the cap shrinks to what is left
        // and fetching stops once MAX_REMOTE_TOTAL_BYTES is reached
        let caps = std::cell::RefCell::new(Vec::new());
        let mut fetch_full = |_u: &str, cap: u64| -> Result<Vec<u8>, String> {
            caps.borrow_mut().push(cap);
            Ok(vec![0u8; cap as usize])
        };
        let mut b = RemoteBudget::new(true);
        let mut got = 0u64;
        for i in 0..10 {
            if let Some(v) = b.fetch(&format!("https://h/{i}.png"), &mut fetch_full) {
                got += v.len() as u64;
            }
        }
        let caps = caps.borrow().clone();
        assert!(caps.iter().all(|&c| c <= MAX_IMAGE_BYTES), "{caps:?}");
        assert_eq!(got, MAX_REMOTE_TOTAL_BYTES);
        assert_eq!(caps.iter().sum::<u64>(), MAX_REMOTE_TOTAL_BYTES, "{caps:?}");
        assert_eq!(*caps.last().unwrap(), MAX_REMOTE_TOTAL_BYTES % MAX_IMAGE_BYTES, "{caps:?}");
        // a fetcher that ignores its cap cannot exceed the total either
        let mut fetch_liar = |_u: &str, _cap: u64| -> Result<Vec<u8>, String> { Ok(vec![0u8; (MAX_REMOTE_TOTAL_BYTES + 1) as usize]) };
        let mut b = RemoteBudget::new(true);
        assert!(b.fetch("https://h/x.png", &mut fetch_liar).is_none());
        assert!(b.fetch("https://h/y.png", &mut fetch_full).is_none());
    }

    #[test]
    fn remote_fetch_is_https_only() {
        assert!(remote_url_check("https://img.example/a.png").is_ok());
        for u in ["http://img.example/a.png", "ftp://img.example/a.png", "file:///etc/passwd", "data:image/png;base64,AA", "javascript:alert(1)", "//img.example/a.png"] {
            assert!(remote_url_check(u).is_err(), "{u} must be refused");
        }
        assert!(remote_url_check("https://u:p@img.example/a.png").is_err(), "credentials");
    }

    #[test]
    fn private_loopback_link_local_ula_cgnat_and_v4_mapped_addresses_are_blocked() {
        let blocked = [
            "127.0.0.1", "127.255.0.9", "0.0.0.0", "0.1.2.3", "10.0.0.1", "172.16.0.1", "172.31.255.255", "192.168.1.1",
            "169.254.169.254", "100.64.0.1", "100.127.255.255", "224.0.0.1", "239.1.2.3", "240.0.0.1", "255.255.255.255",
            "::", "::1", "fe80::1", "febf::1", "fec0::1", "fc00::1", "fd12:3456::1", "ff02::1",
            "::ffff:127.0.0.1", "::ffff:10.0.0.1", "::ffff:8.8.8.8", "::127.0.0.1", "64:ff9b::a9fe:a9fe",
        ];
        for a in blocked {
            assert!(ip_blocked(a.parse().unwrap()), "{a} must be blocked");
        }
        let public = ["8.8.8.8", "1.1.1.1", "100.63.255.255", "100.128.0.1", "172.15.255.255", "172.32.0.1", "192.167.1.1", "169.253.1.1", "223.255.255.254", "2606:4700::1111", "2001:db8::1", "64:ff9b::808:808"];
        for a in public {
            assert!(!ip_blocked(a.parse().unwrap()), "{a} must be allowed");
        }
        // literal hosts in the URL, in every spelling the url crate normalises
        for u in [
            "https://127.0.0.1/a.png", "https://2130706433/a.png", "https://0x7f.1/a.png", "https://017700000001/a.png",
            "https://[::1]/a.png", "https://[::ffff:7f00:1]/a.png", "https://[::ffff:192.168.0.1]/a.png", "https://[fe80::1]/a.png",
            "https://[fd00::1]/a.png", "https://169.254.169.254/latest/meta-data", "https://100.64.1.1/a.png", "https://localhost/a.png",
            "https://LOCALHOST./a.png", "https://x.localhost/a.png", "https://0/a.png",
        ] {
            assert!(remote_url_check(u).is_err(), "{u} must be refused");
        }
        // the connected address (what libsoup reports after connecting) decides, not the name
        assert!(remote_connected_check(Some("93.184.216.34")).is_ok());
        assert!(remote_connected_check(Some("2606:2800:220:1::1")).is_ok());
        for a in ["127.0.0.1", "10.1.2.3", "::1", "::ffff:127.0.0.1", "fe80::1", "fd00::5", "169.254.169.254", "192.168.0.1:443", "[::1]:443"] {
            assert!(remote_connected_check(Some(a)).is_err(), "{a} must be refused");
        }
        assert!(remote_connected_check(None).is_err(), "unknown address fails closed");
        assert!(remote_connected_check(Some("not-an-ip")).is_err());
    }

    #[test]
    fn a_redirect_hop_to_http_or_a_private_address_is_refused() {
        let cur = url::Url::parse("https://img.example/a/b.png").unwrap();
        assert_eq!(remote_redirect_hop(&cur, Some("/c.png")).unwrap().as_str(), "https://img.example/c.png");
        assert_eq!(remote_redirect_hop(&cur, Some("https://cdn.example/x.png")).unwrap().as_str(), "https://cdn.example/x.png");
        for loc in [
            "http://cdn.example/x.png", "//127.0.0.1/x.png", "https://127.0.0.1/x.png", "https://169.254.169.254/latest/meta-data",
            "https://[::ffff:10.0.0.1]/x.png", "https://[fe80::1]/", "https://[fc00::1]/", "https://192.168.1.1/", "https://100.64.0.1/",
            "https://localhost:8080/", "file:///etc/passwd", "https://u:p@cdn.example/x.png",
        ] {
            assert!(remote_redirect_hop(&cur, Some(loc)).is_err(), "redirect to {loc} must be refused");
        }
        assert!(remote_redirect_hop(&cur, None).is_err(), "redirect without Location");
        // the live path uses these helpers on every hop, plus the connected-address check
        let src = include_str!("pdfexport.rs");
        let f = &src[src.find("pub fn fetch_remote(url").unwrap()..];
        let f = &f[..f.find("\n}\n").unwrap()];
        assert!(f.contains("let mut cur = remote_url_check(url)?;"));
        assert!(f.contains("cur = remote_redirect_hop(&cur, loc.as_deref())?;"));
        assert!(f.contains("soup::gio::SocketClientEvent::Connected"));
        assert_eq!(f.matches("remote_connected_check(").count(), 2, "checked at CONNECTED and on the finished message");
        assert!(f.contains("msg.set_flags(soup::MessageFlags::NO_REDIRECT);"), "libsoup must not follow redirects on its own");
    }

    #[test]
    fn math_is_typeset_as_math_markup_and_inlines_mathjax_only_when_needed() {
        let mut img = |_u: &str| None::<String>;
        let md = "$x^2$ and\n\n$$\\frac13$$\n\n$ a$ and `$code$`";
        let (h, _) = render_body(md, false, "T", &mut img);
        assert!(h.contains("<span class=\"math math-inline\">x^2</span>"), "{h}");
        assert!(h.contains("<span class=\"math math-display\">\\frac13</span>"), "{h}");
        assert!(h.contains("$ a$"), "whitespace-padded dollars stay text: {h}");
        assert!(h.contains("<code>$code$</code>"), "math in code stays code: {h}");
        let r = render_html_with("$x^2$", "T", &mut img, &RenderOptions::default());
        assert!(r.html.contains("window.MathJax") && r.html.contains("data:font/woff;base64,"), "math page inlines MathJax and its fonts");
        assert!(r.html.contains("enableAssistiveMml: false"), "the print page does not generate hidden MathML that is never read");
        assert!(r.html.contains("var MAX=64*1024, MAXN=5000") && r.html.contains("length>MAX") && r.html.contains("t<todo.length&&t<MAXN"), "huge inputs follow the same formula caps as the editor");
        assert!(r.html.contains("if(cp>0&&cp<=0x10FFFF)"), "an invalid CSS unicode escape cannot abort the math pass");
        assert!(r.html.contains("try { fixMath(); } finally { document.documentElement.setAttribute('data-math-ready','1'); }"), "the print poll is released even if math normalization throws");
        assert!(r.html.contains("function runTypeset(){ try { typeset(); } catch(e){ document.documentElement.setAttribute('data-math-ready','1'); } }"), "a startup or typeset failure releases the print poll");
        assert!(r.html.contains(".math-block { margin: 1em 0; text-align: center; break-inside: avoid; page-break-inside: avoid; }"), "display math is not split across PDF pages");
        let r2 = render_html_with("plain", "T", &mut img, &RenderOptions::default());
        assert!(!r2.html.contains("window.MathJax"), "a note without math does not embed MathJax");
    }

    #[test]
    fn accent_color_is_parsed_from_appearance_values() {
        assert_eq!(parse_accent("#e04a3a"), Some([0xe0, 0x4a, 0x3a]));
        assert_eq!(parse_accent(" #ABC "), Some([0xaa, 0xbb, 0xcc]));
        assert_eq!(parse_accent(""), None);
        assert_eq!(parse_accent("#12345"), None);
        assert_eq!(parse_accent("e04a3a"), None);
        assert_eq!(parse_accent("#zzzzzz"), None);
    }

    #[test]
    fn mermaid_diagrams_render_only_when_enabled_and_present() {
        let mut img = |_u: &str| None::<String>;
        let md = "# Diagramma\n\n```mermaid\ngraph TD\nA-->B\n```";
        let r = render_html_with(md, "T", &mut img, &RenderOptions::default());
        assert!(r.html.contains("<html data-math-ready=\"1\" data-mermaid-ready=\"0\">"), "mermaid page waits for rendering");
        assert!(r.html.contains("<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'; frame-src 'none'; object-src 'none'\">"), "print page carries the CSP");
        assert!(r.html.contains("class=\"language-mermaid\""), "the fence reaches the print page");
        assert!(r.html.contains("__esbuild_esm_mermaid_nm"), "Mermaid is inlined from the vendored copy");
        assert!(r.html.contains("securityLevel:'strict'") && r.html.contains("htmlLabels:false"), "strict locked configuration");
        assert!(r.html.contains("BAD_EL={script:1,foreignobject:1") && r.html.contains("wrap.className='mermaid-diagram'"), "rendered SVG is scrubbed and wrapped");
        assert!(r.html.contains(".mermaid-diagram svg { max-width: 100%; height: auto; display: block; zoom: 0.9375; }"), "diagrams fit the page column at the reference print scale");
        assert!(r.html.contains("window.PdfMermaid = { render: render }") && !r.html.contains("__PDFMERMAID__"), "the reference print renderer replaces Mermaid for its core diagrams");
        assert!(r.html.contains(".mermaid-error { margin: -1.4pt 0 13.125px;") && r.html.contains("color: #A83836;"), "parse errors keep the reference error style");
        assert!(r.html.contains("look:'classic'"), "flat Mermaid borders, not the neo gradient stroke");
        assert!(r.html.contains("border=bg") && r.html.contains("primaryBorderColor:border") && r.html.contains("actorBorder:border"), "nodes have no visible border, like the custom diagrams");
        assert!(r.html.contains("var NEUTRAL=false, ACCENT='#8a5cf5'") && r.html.contains("var bar=NEUTRAL?'#666666':") && r.html.contains("taskBkgColor:bar"), "gantt bars use the chosen accent, grey when neutral");
        assert!(r.html.contains("function ink(h)") && r.html.contains("var barText=ink(bar)") && r.html.contains("taskTextColor:barText") && !r.html.contains("taskTextColor:'#000000'"), "gantt task text follows the luminance of the bar colour");
        assert!(r.html.contains("PDFM.render(src,NEUTRAL,ACCENT)"), "the custom renderer receives the accent colour");
        assert!(r.html.contains("var txt='#333333', bg='#e5e5e5', border=bg, line='#444444', plate='#f5f5f5'"), "non-neutral base colours equal the neutral palette");
        assert!(r.html.contains("'#086DDD','#EC7500'") && r.html.contains("tv['pie'+(pi+1)]=pie[pi]"), "pie slices and legend get their palette");
        assert!(r.html.contains("sectionBkgColor:section") && r.html.contains("altSectionBkgColor:section"), "gantt section bands are explicitly filled");
        let custom = RenderOptions { accent: [0xe0, 0x4a, 0x3a], ..RenderOptions::default() };
        let chosen = render_html_with(md, "T", &mut img, &custom);
        assert!(chosen.html.contains("var NEUTRAL=false, ACCENT='#e04a3a'"), "the chosen accent reaches the print script");
        let neutral = render_html_with(md, "T", &mut img, &RenderOptions { neutral_colors: true, accent: [0xe0, 0x4a, 0x3a], ..RenderOptions::default() });
        assert!(neutral.html.contains("var NEUTRAL=true, ACCENT='#e04a3a'") && neutral.html.contains("var bar=NEUTRAL?'#666666':"), "neutral colors keep gantt bars grey");
        assert!(include_str!("../../ui/pdfmermaid.js").contains("bar: neutral ? '#666666' : normAccent(accent)"), "custom gantt bars follow the accent");
        assert!(include_str!("../../ui/pdfmermaid.js").contains("function renderER2") && include_str!("../../ui/pdfmermaid.js").contains("strokeRect(q3.x, q3.y, q3.w, q3.h, RX, COL.fill, lay.stroke, 1)"), "ER entities use the print table borders");
        assert!(r.html.contains("dedupeGantt") && r.html.contains("aria-roledescription')!=='gantt'"), "gantt duplicate date ticks are removed before the SVG is imported");
        assert!(r.html.contains("document.importNode(dedupeGantt(scrub(r)),true)"), "the gantt tick cleanup runs on the scrubbed SVG");
        assert!(r.html.contains("setTimeout(finish, 12000)"), "a bad diagram cannot hang the export");

        let plain = render_html_with("plain", "T", &mut img, &RenderOptions::default());
        assert!(!plain.html.contains("__esbuild_esm_mermaid_nm"), "a note without a mermaid fence does not embed Mermaid");
        assert!(plain.html.contains("<html data-math-ready=\"1\" data-mermaid-ready=\"1\">"));

        let off = RenderOptions { mermaid: false, ..RenderOptions::default() };
        let no = render_html_with(md, "T", &mut img, &off);
        assert!(!no.html.contains("__esbuild_esm_mermaid_nm"), "Mermaid off must not inline the engine");
        assert!(no.html.contains("<pre class=\"language-mermaid\"><code class=\"language-mermaid\">graph TD"), "the fence stays as plain code");
        assert!(no.html.contains("<html data-math-ready=\"1\" data-mermaid-ready=\"1\">"));

        let math_and_mermaid = render_html_with("$x$\n\n```mermaid\ngraph TD\nA-->B\n```", "T", &mut img, &RenderOptions::default());
        assert!(math_and_mermaid.html.contains("<html data-math-ready=\"0\" data-mermaid-ready=\"0\">"), "both async engines hold the print job");
    }

    #[test]
    fn stretchy_math_extensions_cover_both_sides_and_draw_svg() {
        // MathJax draws stretchy pieces with pseudo-elements scaled up to 500x.
        // Replace each piece in its own MJX-EXT box with SVG so it does not
        // cross the brace cusp and keeps a small PDF text box. Both left and
        // right delimiters need metrics.
        let mut img = |_u: &str| None::<String>;
        let r = render_html_with("$$\\left\\{ x \\right\\}$$", "T", &mut img, &RenderOptions::default());
        for key in [
            r#"'\u23AA':[[384,504]]"#,
            r#"'\u239C':[[291,417]]"#,
            r#"'\u239F':[[457,583]]"#,
            r#"'\u23A2':[[319,403]]"#,
            r#"'\u23A5':[[263,347]]"#,
            r#"'\u2223':[[145,188]]"#,
            r#"'\u2225':[[145,188],[367,410]]"#,
            r#"'\u23D0':[[312,355]]"#,
            r#"'\u2016':[[257,300],[478,521]]"#,
            r#"'\uE000':[[702,742]]"#,
            r#"'\u2013':[[248,285]]"#,
            r#"'\u2212':[[230,270]]"#,
            r#"'\uE154':[[0,120]]"#,
            r#"'\u003D':[[133,173],[327,367]]"#,
            r#"'\u2261':[[36,76],[230,270],[424,464]]"#,
            r#"'\u00AF':[[544,590]]"#,
        ] {
            assert!(r.html.contains(key), "missing stretchy ext metric {key}");
        }
        assert!(r.html.contains("createElementNS(NS,'svg')"), "stretchy ext pieces use SVG");
        assert!(r.html.contains("Math.floor(rminx)"), "SVG root box is snapped to integer CSS pixels");
        assert!(r.html.contains("hrects.push([it.px,y0,it.ew,h0])"), "each bar of a multi-bar delimiter is drawn");
        assert!(r.html.contains("probe.getBoundingClientRect().width") && r.html.contains("Z=rw/100") && r.html.contains("r.left/Z") && r.html.contains("fs16/16"), "stretchy geometry compensates for the export zoom so SVG pieces stay aligned at any scale");
        assert!(!r.html.contains("os-mjx-bar"), "old full-height CSS bars must not come back");
    }

    #[test]
    fn wikilink_image_embeds_render_like_markdown_images() {
        let mut img = |u: &str| (u == "pic.svg" || u == "dir/pic.png").then(|| format!("data:image/png;base64,{}", u.len()));
        let md = "![[pic.svg]] and ![[dir/pic.png|alt text]]\n\n![[missing.png]]\n\n```\n![[pic.svg]]\n```\n\n![[Note]]";
        let (h, _) = render_body(md, false, "T", &mut img);
        assert!(h.contains("<img src=\"data:image/png;base64,7\" alt=\"pic.svg\">"), "{h}");
        assert!(h.contains("<img src=\"data:image/png;base64,11\" alt=\"alt text\">"), "{h}");
        assert!(h.contains("<span class=\"img-alt\">missing.png</span>"), "missing embed falls back to alt: {h}");
        assert_eq!(h.matches("<img ").count(), 2, "the fenced embed is not an image: {h}");
        assert!(h.contains("![[Note]]"), "a note embed stays literal: {h}");
        assert!(h.contains("<pre><code>![[pic.svg]]\n</code></pre>"), "code block keeps its text: {h}");
    }

    #[test]
    fn remote_images_are_fetched_only_after_the_dialog_returned_a_path() {
        let calls = std::cell::Cell::new(0usize);
        let mut fetch = |_u: &str, _cap: u64| -> Result<Vec<u8>, String> {
            calls.set(calls.get() + 1);
            Ok(vec![1, 2, 3])
        };
        let md = "![a](https://example.com/a.png)";
        // cancelled dialog: no render, no fetch
        let mut budget = RemoteBudget::new(true);
        let r = render_after_dialog(|| Ok(None::<String>), || {
            let mut img = |u: &str| budget.fetch(u, &mut fetch).map(|_| "data:image/png;base64,AA==".to_string());
            render_html_with(md, "T", &mut img, &RenderOptions::default())
        });
        assert!(matches!(r, Ok(None)));
        assert_eq!(calls.get(), 0);
        // dialog error: no render, no fetch
        let r = render_after_dialog(|| Err::<Option<String>, _>("portal down".to_string()), || calls.set(calls.get() + 100));
        assert!(r.is_err());
        assert_eq!(calls.get(), 0);
        // a path: the render runs, after the dialog, and fetches
        let order = std::cell::RefCell::new(Vec::new());
        let r = render_after_dialog(
            || {
                order.borrow_mut().push("dialog");
                Ok(Some("/tmp/x.pdf".to_string()))
            },
            || {
                order.borrow_mut().push("render");
                let mut img = |u: &str| budget.fetch(u, &mut fetch).map(|_| "data:image/png;base64,AA==".to_string());
                render_html_with(md, "T", &mut img, &RenderOptions::default())
            },
        );
        let (p, rendered) = r.unwrap().unwrap();
        assert_eq!(p, "/tmp/x.pdf");
        assert!(rendered.html.contains("<img"), "{}", rendered.html);
        assert_eq!(calls.get(), 1);
        assert_eq!(*order.borrow(), vec!["dialog", "render"]);
    }

}
