// SPDX-License-Identifier: GPL-3.0-or-later
/* bases/html.rs — html() values (BASES-FMT-22) through the D-2 allow-list
   sanitiser (SPEC §3 D-2).

   Deny by default. A single linear pass tokenises the fragment (no DOM, no
   recursion); the output is RE-SERIALISED from the tokens, never copied from
   the input, so malformed markup cannot break out of an attribute or tag.

   - allowed elements: b i em strong u s del mark code kbd sub sup small span
     br p ul ol li blockquote a img
   - allowed attributes: a[href] (http/https/mailto only; emitted with
     class="ext" rel="noopener"), img[src alt width height] (src only when it
     is a vault-relative path; remote/file/scheme URLs are dropped and the
     image is marked class="bases-blocked", D-1), span[class] limited to
     `bases-*` tokens
   - script style iframe object embed link meta svg math template noscript
     textarea title xmp noembed noframes: element AND content dropped
   - every other tag dropped, its text kept (escaped); comments, doctype and
     processing instructions dropped; every on* / style / srcset / formaction
     attribute and javascript:/data:/vbscript: URL removed
   - open-element stack capped at MAX_DEPTH; deeper tags are dropped (text
     kept), so the output nesting is bounded too. */

const ALLOWED: &[&str] = &[
    "b", "i", "em", "strong", "u", "s", "del", "mark", "code", "kbd", "sub", "sup", "small", "span", "br", "p",
    "ul", "ol", "li", "blockquote", "a", "img",
];
const VOID: &[&str] = &["br", "img", "link", "meta", "embed", "hr", "wbr", "input", "area", "base", "col", "source", "track", "param"];
/// element and everything inside it is removed
const DROP_ALL: &[&str] = &[
    "script", "style", "iframe", "object", "embed", "link", "meta", "svg", "math", "template", "noscript",
    "textarea", "title", "xmp", "noembed", "noframes",
];
/// content is raw text up to the matching end tag (HTML raw-text elements)
const RAW: &[&str] = &["script", "style", "iframe", "textarea", "title", "xmp", "noembed", "noframes", "noscript"];
pub const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Text(String),
    Start { name: String, attrs: Vec<(String, String)>, selfclose: bool },
    End(String),
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') { return s.to_string(); }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let t = &rest[i + 1..];
        let end = t.char_indices().take(12).find(|(_, c)| *c == ';').map(|(j, _)| j);
        let rep = end.and_then(|j| {
            let name = &t[..j];
            let ch = match name {
                "amp" => Some('&'), "lt" => Some('<'), "gt" => Some('>'), "quot" => Some('"'),
                "apos" => Some('\''), "nbsp" => Some('\u{a0}'),
                _ => {
                    let n = if let Some(h) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                        u32::from_str_radix(h, 16).ok()
                    } else if let Some(d) = name.strip_prefix('#') { d.parse::<u32>().ok() } else { None };
                    n.map(|n| char::from_u32(n).filter(|c| *c != '\0').unwrap_or('\u{fffd}'))
                }
            };
            ch.map(|c| (c, j))
        });
        match rep {
            Some((c, j)) => { out.push(c); rest = &t[j + 1..]; }
            None => { out.push('&'); rest = t; }
        }
    }
    out.push_str(rest);
    out
}

fn is_name_start(b: u8) -> bool { b.is_ascii_alphabetic() }

/// ASCII case-insensitive search of a short needle (≤ 10 bytes): O(n·m)
/// with m bounded, no copy of the haystack.
fn find_ci(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.len() > hay.len() { return None; }
    (0..=hay.len() - needle.len()).find(|&k| hay[k..k + needle.len()].eq_ignore_ascii_case(needle))
}

/// Linear tokeniser. Unclosed constructs at the end become text / are dropped.
fn tokenize(h: &str) -> Vec<Tok> {
    let b = h.as_bytes();
    let n = b.len();
    let mut toks = Vec::new();
    let mut text = String::new();
    let mut i = 0;
    let flush = |text: &mut String, toks: &mut Vec<Tok>| {
        if !text.is_empty() { toks.push(Tok::Text(decode_entities(text))); text.clear(); }
    };
    while i < n {
        let c = b[i];
        if c != b'<' {
            let j = h[i..].find('<').map(|k| i + k).unwrap_or(n);
            text.push_str(&h[i..j]);
            i = j;
            continue;
        }
        // comment / doctype / processing instruction: dropped
        if h[i..].starts_with("<!--") {
            flush(&mut text, &mut toks);
            i = h[i + 4..].find("-->").map(|k| i + 4 + k + 3).unwrap_or(n);
            continue;
        }
        if i + 1 < n && (b[i + 1] == b'!' || b[i + 1] == b'?') {
            flush(&mut text, &mut toks);
            i = h[i..].find('>').map(|k| i + k + 1).unwrap_or(n);
            continue;
        }
        let end = i + 1 < n && b[i + 1] == b'/';
        let ns = if end { i + 2 } else { i + 1 };
        if ns >= n || !is_name_start(b[ns]) {
            // `</>` and `</ ...` are dropped like a bogus comment; a lone `<` is text
            if end {
                flush(&mut text, &mut toks);
                i = h[i..].find('>').map(|k| i + k + 1).unwrap_or(n);
            } else { text.push('<'); i += 1; }
            continue;
        }
        flush(&mut text, &mut toks);
        let mut j = ns;
        while j < n && !b[j].is_ascii_whitespace() && b[j] != b'/' && b[j] != b'>' { j += 1; }
        let name = h[ns..j].to_ascii_lowercase();
        // attributes
        let mut attrs = Vec::new();
        let mut selfclose = false;
        let mut closed = false;
        loop {
            while j < n && (b[j].is_ascii_whitespace() || b[j] == b'/') {
                if b[j] == b'/' { selfclose = j + 1 < n && b[j + 1] == b'>'; }
                j += 1;
            }
            if j >= n { break; }
            if b[j] == b'>' { j += 1; closed = true; break; }
            let a0 = j;
            while j < n && !b[j].is_ascii_whitespace() && b[j] != b'/' && b[j] != b'>' && (b[j] != b'=' || j == a0) { j += 1; }
            let an = h[a0..j].to_ascii_lowercase();
            while j < n && b[j].is_ascii_whitespace() { j += 1; }
            let mut val = String::new();
            if j < n && b[j] == b'=' {
                j += 1;
                while j < n && b[j].is_ascii_whitespace() { j += 1; }
                if j < n && (b[j] == b'"' || b[j] == b'\'') {
                    let q = b[j];
                    let v0 = j + 1;
                    let v1 = h[v0..].find(q as char).map(|k| v0 + k).unwrap_or(n);
                    val = decode_entities(&h[v0..v1]);
                    j = (v1 + 1).min(n);
                } else {
                    let v0 = j;
                    while j < n && !b[j].is_ascii_whitespace() && b[j] != b'>' { j += 1; }
                    val = decode_entities(&h[v0..j]);
                }
            }
            if !an.is_empty() && !attrs.iter().any(|(k, _): &(String, String)| *k == an) { attrs.push((an, val)); }
        }
        i = j;
        // a tag cut off by the end of the input is dropped (browser EOF-in-tag)
        if !closed { break; }
        if end { toks.push(Tok::End(name)); continue; }
        let raw = RAW.contains(&name.as_str());
        toks.push(Tok::Start { name: name.clone(), attrs, selfclose });
        if raw && !selfclose {
            // raw text up to `</name` (case-insensitive); its content is never parsed
            let close = format!("</{name}");
            match find_ci(&b[i..], close.as_bytes()) {
                Some(k) => {
                    let body = &h[i..i + k];
                    if !body.is_empty() { toks.push(Tok::Text(body.to_string())); }
                    let after = i + k;
                    i = h[after..].find('>').map(|m| after + m + 1).unwrap_or(n);
                    toks.push(Tok::End(name));
                }
                None => { if i < n { toks.push(Tok::Text(h[i..].to_string())); } i = n; toks.push(Tok::End(name)); }
            }
        }
    }
    flush(&mut text, &mut toks);
    toks
}

fn esc(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
}

/// scheme of a URL the way a browser sees it: ASCII control/space chars are
/// ignored, case-insensitive
fn scheme(u: &str) -> Option<String> {
    let clean: String = u.chars().filter(|c| !c.is_ascii_control() && *c != ' ').collect();
    let colon = clean.find(':')?;
    let s = &clean[..colon];
    if s.is_empty() || s.contains(['/', '?', '#']) { return None; }
    Some(s.to_ascii_lowercase())
}

fn safe_href(u: &str) -> Option<String> {
    let u = u.trim();
    match scheme(u)?.as_str() { "http" | "https" | "mailto" => Some(u.to_string()), _ => None }
}

/// vault-relative image path: no scheme, not absolute, no `..` segment
fn vault_src(u: &str) -> Option<String> {
    let u = u.trim();
    if u.is_empty() || scheme(u).is_some() || u.starts_with('/') || u.contains('\\') || u.chars().any(|c| c.is_ascii_control()) {
        return None;
    }
    if u.split('/').any(|seg| seg == "..") { return None; }
    Some(u.to_string())
}

fn allowed_attrs(name: &str, attrs: &[(String, String)]) -> Vec<(String, String)> {
    let get = |k: &str| attrs.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str());
    let mut out = Vec::new();
    match name {
        "a" => {
            if let Some(h) = get("href").and_then(safe_href) {
                out.push(("href".into(), h));
                out.push(("class".into(), "ext".into()));
                out.push(("rel".into(), "noopener".into()));
            }
        }
        "img" => {
            match get("src") {
                Some(s) => match vault_src(s) {
                    Some(p) => out.push(("src".into(), p)),
                    None => out.push(("class".into(), "bases-blocked".into())),
                },
                None => {}
            }
            if let Some(a) = get("alt") { out.push(("alt".into(), a.to_string())); }
            for k in ["width", "height"] {
                if let Some(v) = get(k) {
                    let v = v.trim();
                    if !v.is_empty() && v.len() <= 6 && v.bytes().all(|b| b.is_ascii_digit()) { out.push((k.into(), v.to_string())); }
                }
            }
        }
        "span" => {
            if let Some(c) = get("class") {
                let keep: Vec<&str> = c.split_ascii_whitespace().filter(|t| t.starts_with("bases-") && t.len() <= 64 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).collect();
                if !keep.is_empty() { out.push(("class".into(), keep.join(" "))); }
            }
        }
        _ => {}
    }
    out
}

/// A sanitised node stream: what the renderer may emit.
#[derive(Debug, Clone, PartialEq)]
enum Node { Text(String), Open(&'static str, Vec<(String, String)>), Close(&'static str), Void(&'static str, Vec<(String, String)>) }

fn intern(name: &str) -> Option<&'static str> { ALLOWED.iter().copied().find(|a| *a == name) }

fn sanitise_nodes(h: &str) -> Vec<Node> {
    let mut out = Vec::new();
    let mut stack: Vec<&'static str> = Vec::new();
    // inside a dropped element: (name, same-name depth)
    let mut drop: Option<(String, usize)> = None;
    for t in tokenize(h) {
        if let Some((dn, d)) = &mut drop {
            match &t {
                Tok::Start { name, selfclose, .. } if name == dn && !*selfclose && !VOID.contains(&name.as_str()) => *d += 1,
                Tok::End(name) if name == dn => { if *d == 0 { drop = None; } else { *d -= 1; } }
                _ => {}
            }
            continue;
        }
        match t {
            Tok::Text(s) => out.push(Node::Text(s)),
            Tok::Start { name, attrs, selfclose } => {
                if DROP_ALL.contains(&name.as_str()) {
                    if !selfclose && !VOID.contains(&name.as_str()) { drop = Some((name, 0)); }
                    continue;
                }
                let Some(n) = intern(&name) else { continue };
                let attrs = allowed_attrs(n, &attrs);
                if VOID.contains(&n) { out.push(Node::Void(n, attrs)); continue; }
                if selfclose || stack.len() >= MAX_DEPTH { continue; }
                stack.push(n);
                out.push(Node::Open(n, attrs));
            }
            Tok::End(name) => {
                let Some(n) = intern(&name) else { continue };
                if let Some(pos) = stack.iter().rposition(|x| *x == n) {
                    while stack.len() > pos { out.push(Node::Close(stack.pop().expect("non-empty"))); }
                }
            }
        }
    }
    while let Some(n) = stack.pop() { out.push(Node::Close(n)); }
    out
}

/// The D-2 sanitised markup of an html() value (the only form the UI may
/// insert as markup).
pub fn sanitise(h: &str) -> String {
    let mut s = String::with_capacity(h.len());
    let attrs_out = |a: &[(String, String)], s: &mut String| {
        for (k, v) in a { s.push(' '); s.push_str(k); s.push_str("=\""); esc(v, s); s.push('"'); }
    };
    for n in sanitise_nodes(h) {
        match n {
            Node::Text(t) => esc(&t, &mut s),
            Node::Open(n, a) => { s.push('<'); s.push_str(n); attrs_out(&a, &mut s); s.push('>'); }
            Node::Void(n, a) => { s.push('<'); s.push_str(n); attrs_out(&a, &mut s); s.push('>'); }
            Node::Close(n) => { s.push_str("</"); s.push_str(n); s.push('>'); }
        }
    }
    s
}

/// Visible text of the sanitised fragment, everything concatenated.
pub fn text_of(h: &str) -> String {
    sanitise_nodes(h).into_iter().filter_map(|n| if let Node::Text(t) = n { Some(t) } else { None }).collect()
}

/// Cell text of an html() value the way the corpus records it: every
/// top-level node is one line (whitespace-collapsed); whitespace-only
/// top-level text is dropped (corpus 0024 `<b>bold</b> <i>it</i>` → `bold`
/// / `it`).
pub fn cell_text(h: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let push = |cur: &mut String, lines: &mut Vec<String>| {
        let t = super::expr::value::collapse_ws(cur);
        if !t.is_empty() { lines.push(t); }
        cur.clear();
    };
    for n in sanitise_nodes(h) {
        match n {
            Node::Text(t) => { cur.push_str(&t); if depth == 0 { push(&mut cur, &mut lines); } }
            Node::Open(..) => { if depth == 0 { push(&mut cur, &mut lines); } depth += 1; }
            Node::Close(_) => { depth = depth.saturating_sub(1); if depth == 0 { push(&mut cur, &mut lines); } }
            Node::Void(n, _) => { if n == "br" { cur.push(' '); } if depth == 0 { push(&mut cur, &mut lines); } }
        }
    }
    push(&mut cur, &mut lines);
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D-2 golden table: SEM-22 payloads and friends → exact sanitised output. BASES-SEM-23: no
    /// script / handler / javascript: URL survives (allow-list), so synced content cannot execute.
    #[test]
    fn bases_html_sanitiser() {
        let t: &[(&str, &str)] = &[
            // corpus 024 benign markup unchanged
            ("<b>bold</b> <i>it</i>", "<b>bold</b> <i>it</i>"),
            ("<a href='https://example.invalid'>ln</a>", "<a href=\"https://example.invalid\" class=\"ext\" rel=\"noopener\">ln</a>"),
            // SEM-22 payloads
            ("<img src=x onerror=alert(1)>", "<img src=\"x\">"),
            ("<img src=\"http://127.0.0.1:1/a.png\" onerror=\"window.__PWN=1\">", "<img class=\"bases-blocked\">"),
            ("<script>window.__PWN=1</script>ok", "ok"),
            ("<SCRIPT>alert(1)</ScRiPt >after", "after"),
            ("<script>document.write('</scr'+'ipt>')</script>x", "x"),
            ("<iframe src=\"http://127.0.0.1:1/iframe\"></iframe>t", "t"),
            ("<iframe src=x><b>in</b></iframe>t", "t"),
            ("<svg onload=alert(1)><circle/></svg>s", "s"),
            ("<svg><svg></svg><b>x</b></svg>y", "y"),
            ("<style>body{background:url(http://x/)}</style>z", "z"),
            ("<link rel=stylesheet href=http://x/a.css>l", "l"),
            ("<a href=\"javascript:alert(1)\">j</a>", "<a>j</a>"),
            ("<a href=\" JaVa\tScRiPt:alert(1)\">j</a>", "<a>j</a>"),
            ("<a href=\"data:text/html,<script>x</script>\">d</a>", "<a>d</a>"),
            ("<a href=\"vbscript:x\">v</a>", "<a>v</a>"),
            ("<a href=\"mailto:a@b.c\">m</a>", "<a href=\"mailto:a@b.c\" class=\"ext\" rel=\"noopener\">m</a>"),
            ("<object data=x.swf><embed src=y></object>o", "o"),
            ("<embed src=y>e", "e"),
            ("<meta http-equiv=refresh content=0>m", "m"),
            ("<template><img src=x onerror=1></template>t", "t"),
            ("<math><mi>x</mi></math>m", "m"),
            // unknown tags dropped, text kept; style/handlers removed
            ("<div style=\"x\" onclick=\"y\">d</div>", "d"),
            ("<p style=\"color:red\" onmouseover=\"x\">p</p>", "<p>p</p>"),
            ("<span class=\"bases-a evil bases-b\" onclick=x>s</span>", "<span class=\"bases-a bases-b\">s</span>"),
            ("<img src=\"a.png\" srcset=\"http://x 2x\" width=10 height=\"20px\" alt='q\"'>", "<img src=\"a.png\" alt=\"q&quot;\" width=\"10\">"),
            ("<img src=\"../../etc/hostname\">", "<img class=\"bases-blocked\">"),
            ("<img src=\"file:///etc/passwd\">", "<img class=\"bases-blocked\">"),
            ("<img src=\"//evil/x.png\">", "<img class=\"bases-blocked\">"),
            ("<button formaction=javascript:x>b</button>", "b"),
            // malformed markup cannot break out
            ("<b title=\"\"><script>x</script>\">q", "<b>&quot;&gt;q</b>"),
            ("a < b > c & d", "a &lt; b &gt; c &amp; d"),
            ("<b>unclosed", "<b>unclosed</b>"),
            ("</i>stray<i", "stray"),
            ("<!-- <script>x</script> -->c", "c"),
            ("<!doctype html>d", "d"),
            ("&lt;script&gt;", "&lt;script&gt;"),
            ("&#x3c;b&#62;", "&lt;b&gt;"),
            ("<b><i>x</b>y</i>", "<b><i>x</i></b>y"),
        ];
        let mut bad = Vec::new();
        for (i, o) in t {
            let got = sanitise(i);
            if got != *o { bad.push(format!("{i:?}\n  want {o:?}\n  got  {got:?}")); }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn bases_html_cell_text() {
        assert_eq!(cell_text("<b>bold</b> <i>it</i>"), "bold\nit");
        assert_eq!(cell_text("<a href='https://example.invalid'>ln</a>"), "ln");
        assert_eq!(cell_text("plain  text"), "plain text");
        assert_eq!(cell_text("<script>x</script>"), "");
    }

    #[test]
    fn bases_html_deep_nesting_bounded() {
        let h = "<b>".repeat(100_000) + "x";
        let s = sanitise(&h);
        assert_eq!(s.matches("<b>").count(), MAX_DEPTH);
        assert!(s.contains('x'));
        // unterminated constructs never panic
        for h in ["<", "<a", "<a href=", "<a href='", "<!--", "<script", "<script>", "&#xffffffff;", "&#0;", "<\u{e9}>"] {
            let _ = sanitise(h);
            let _ = cell_text(h);
        }
    }
}
