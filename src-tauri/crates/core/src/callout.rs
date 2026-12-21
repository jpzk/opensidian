// SPDX-License-Identifier: GPL-3.0-or-later
//! #59 slice 1 — Obsidian callouts in the reading render.
//!
//! A blockquote whose FIRST source line is `[!type]`, `[!type]+` or `[!type]-`
//! (optionally `[!type|metadata]`, then an optional title) renders as
//! Obsidian's own DOM, so stock theme CSS matches it unchanged:
//!
//! ```text
//! div.callout[data-callout=<type>][data-callout-metadata][data-callout-fold=+|-|""]
//!   (+ .is-collapsible when folded, + .is-collapsed for "-")
//!   > div.callout-title > div.callout-icon (svg) + div.callout-title-inner
//!                         (+ div.callout-fold when foldable)
//!   > div.callout-content            (omitted when the callout has no body)
//! ```
//!
//! The type is matched case-insensitively and lowercased into data-callout; an
//! unknown type keeps its own name there (custom CSS callouts) and takes the
//! default "note" icon, as in Obsidian. Colours and the icon NAME come from
//! CSS (--callout-color / --callout-icon, ui/style.css), never from here.
//!
//! Security: this module only ever emits its OWN fixed markup plus `esc`aped
//! attribute values. Title and body text keep flowing through the caller's
//! normal event path (raw HTML demoted to text, links scheme-checked), so a
//! callout is exactly as inert as the blockquote it replaces.
use crate::html::esc;

/// what the first line of a blockquote says, when it opens a callout
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    /// lowercased type, e.g. "note", "tldr", "my-custom"
    pub ty: String,
    /// text after `|` inside the brackets ("" when none)
    pub meta: String,
    /// "+", "-" or ""
    pub fold: &'static str,
    /// byte length of `[!type|meta]` + fold char at the start of the line
    pub len: usize,
}

/// parse `line` (the quote's first line with its `>` marker already removed)
pub fn head(line: &str) -> Option<Head> {
    let line = line.trim_start_matches([' ', '\t']);
    let s = line.strip_prefix("[!")?;
    let close = s.find(']')?;
    let inner = &s[..close];
    if inner.is_empty() || inner.contains(['[', '\n', '\r']) {
        return None;
    }
    let (ty, meta) = match inner.find('|') {
        Some(i) => (&inner[..i], &inner[i + 1..]),
        None => (inner, ""),
    };
    if ty.is_empty() || ty.trim() != ty || ty.contains(char::is_whitespace) {
        return None;
    }
    let after = &s[close + 1..];
    let fold = if after.starts_with('+') {
        "+"
    } else if after.starts_with('-') {
        "-"
    } else {
        ""
    };
    let len = 2 + close + 1 + fold.len();
    let rest = &line[len..];
    // `[!note]x` is not a callout: the marker must end the line or be followed by blank
    if !(rest.is_empty() || rest.starts_with([' ', '\t', '\r', '\n'])) {
        return None;
    }
    Some(Head { ty: ty.to_lowercase(), meta: meta.trim().to_string(), fold, len })
}

/// the first source line of a blockquote starting at byte `start` of `src`
/// (which points at its `>`), without the marker and its one optional space
pub fn first_line(src: &str, start: usize) -> &str {
    let s = src.get(start..).unwrap_or("");
    let s = &s[..s.find('\n').unwrap_or(s.len())];
    let s = s.trim_start_matches([' ', '\t']);
    let s = s.strip_prefix('>').unwrap_or(s);
    s.strip_prefix([' ', '\t']).unwrap_or(s)
}

/// Obsidian's built-in default icon per type (aliases included). Unknown -> pencil (note).
pub fn icon(ty: &str) -> &'static str {
    match ty {
        "abstract" | "summary" | "tldr" => "clipboard-list",
        "info" => "info",
        "todo" => "check-circle-2",
        "tip" | "hint" | "important" => "flame",
        "success" | "check" | "done" => "check",
        "question" | "help" | "faq" => "help-circle",
        "warning" | "caution" | "attention" => "alert-triangle",
        "failure" | "fail" | "missing" => "x",
        "danger" | "error" => "zap",
        "bug" => "bug",
        "example" => "list",
        "quote" | "cite" => "quote",
        _ => "pencil",
    }
}

/// icon bodies: lucide-static 1.70.0 (ISC licence, https://lucide.dev), 24x24 stroke paths.
/// Copied byte-for-byte from the frozen LUCIDE table in ui/icons.js; the icon_parity test
/// below parses that file and fails on any drift. The last entry (pencil) is the fallback.
pub const ICONS: &[(&str, &str)] = &[
    ("clipboard-list", r#"<rect width="8" height="4" x="8" y="2" rx="1" ry="1" /><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2" /><path d="M12 11h4" /><path d="M12 16h4" /><path d="M8 11h.01" /><path d="M8 16h.01" />"#),
    ("info", r#"<circle cx="12" cy="12" r="10" /><path d="M12 16v-4" /><path d="M12 8h.01" />"#),
    ("check-circle-2", r#"<circle cx="12" cy="12" r="10" /><path d="m16 9-5.5 5.5L8 12" />"#),
    ("flame", r#"<path d="M12 3q1 4 4 6.5t3 5.5a1 1 0 0 1-14 0 5 5 0 0 1 1-3 1 1 0 0 0 5 0c0-2-1.5-3-1.5-5q0-2 2.5-4" />"#),
    ("check", r#"<path d="M20 6 9 17l-5-5" />"#),
    ("help-circle", r#"<circle cx="12" cy="12" r="10" /><path d="M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3" /><path d="M12 17h.01" />"#),
    ("alert-triangle", r#"<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3" /><path d="M12 9v4" /><path d="M12 17h.01" />"#),
    ("x", r#"<path d="M18 6 6 18" /><path d="m6 6 12 12" />"#),
    ("zap", r#"<path d="M15.914 4a1.5 1.5 0 00-2.474-1.561l-9 9A1.5 1.5 0 005.5 14h4.002a.5.5 0 01.471.666L8.086 20a1.5 1.5 0 002.475 1.56l9-9A1.5 1.5 0 0018.5 10h-3.997a.5.5 0 01-.472-.667z" />"#),
    ("bug", r#"<path d="M12 20v-9" /><path d="M14 7a4 4 0 0 1 4 4v3a6 6 0 0 1-12 0v-3a4 4 0 0 1 4-4z" /><path d="M14.12 3.88 16 2" /><path d="M21 21a4 4 0 0 0-3.81-4" /><path d="M21 5a4 4 0 0 1-3.55 3.97" /><path d="M22 13h-4" /><path d="M3 21a4 4 0 0 1 3.81-4" /><path d="M3 5a4 4 0 0 0 3.55 3.97" /><path d="M6 13H2" /><path d="m8 2 1.88 1.88" /><path d="M9 7.13V6a3 3 0 1 1 6 0v1.13" />"#),
    ("list", r#"<path d="M3 5h.01" /><path d="M3 12h.01" /><path d="M3 19h.01" /><path d="M8 5h13" /><path d="M8 12h13" /><path d="M8 19h13" />"#),
    ("quote", r#"<path d="M16 3a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2 1 1 0 0 1 1 1v1a2 2 0 0 1-2 2 1 1 0 0 0-1 1v2a1 1 0 0 0 1 1 6 6 0 0 0 6-6V5a2 2 0 0 0-2-2z" /><path d="M5 3a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2 1 1 0 0 1 1 1v1a2 2 0 0 1-2 2 1 1 0 0 0-1 1v2a1 1 0 0 0 1 1 6 6 0 0 0 6-6V5a2 2 0 0 0-2-2z" />"#),
    ("chevron-down", r#"<path d="m6 9 6 6 6-6" />"#),
    ("pencil", r#"<path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z" /><path d="m15 5 4 4" />"#),
];

fn icon_paths(name: &str) -> &'static str {
    let fallback = ICONS[ICONS.len() - 1].1; // pencil
    ICONS.iter().find(|(n, _)| *n == name).map_or(fallback, |(_, b)| *b)
}

pub fn svg(name: &'static str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" class=\"svg-icon lucide-{name}\" data-icon=\"{name}\">{}</svg>",
        icon_paths(name)
    )
}

/// the opening markup up to (and including) the open title-inner div
pub fn open(h: &Head) -> String {
    let cls = match h.fold {
        "-" => "callout is-collapsible is-collapsed",
        "+" => "callout is-collapsible",
        _ => "callout",
    };
    format!(
        "<div data-callout-metadata=\"{}\" data-callout-fold=\"{}\" data-callout=\"{}\" class=\"{cls}\"><div class=\"callout-title\" dir=\"auto\"><div class=\"callout-icon\">{}</div><div class=\"callout-title-inner\">",
        esc(&h.meta),
        h.fold,
        esc(&h.ty),
        svg(icon(&h.ty))
    )
}

/// Obsidian's title when none was written: the type with its first letter upper-cased
pub fn default_title(ty: &str) -> String {
    let mut cs = ty.chars();
    match cs.next() {
        Some(c) => esc(&(c.to_uppercase().collect::<String>() + cs.as_str())),
        None => String::new(),
    }
}

/// closes title-inner (+ fold chevron) and the title row
pub fn close_title(h: &Head) -> String {
    let fold = match h.fold {
        "-" => format!("<div class=\"callout-fold is-collapsed\">{}</div>", svg("chevron-down")),
        "+" => format!("<div class=\"callout-fold\">{}</div>", svg("chevron-down")),
        _ => String::new(),
    };
    format!("</div>{fold}</div>")
}

pub const CONTENT_OPEN: &str = "<div class=\"callout-content\">";

/// strip the `[!type]f` marker (and the blank after it) from the header text
/// buffer. `buf` is pulldown's text, which equals the source unless the marker
/// held an escape/entity; then fall back to "everything up to the first `]`".
pub fn strip_marker(buf: &mut String, src_line: &str, h: &Head) {
    let src_line = src_line.trim_start_matches([' ', '\t']);
    let n = if buf.starts_with(&src_line[..h.len]) {
        h.len
    } else if let Some(i) = buf.find(']') {
        i + 1 + if buf[i + 1..].starts_with(['+', '-']) && !h.fold.is_empty() { 1 } else { 0 }
    } else {
        0
    };
    buf.drain(..n);
    let ws = buf.len() - buf.trim_start_matches([' ', '\t']).len();
    buf.drain(..ws);
}

// Parses ui/icons.js at test time (std only) and asserts every callout.rs
// ICONS body is byte-identical to the frozen LUCIDE entry (resolving
// LUCIDE_ALIAS keys), so the Rust copy cannot drift.
#[cfg(test)]
mod icon_parity {
    use super::ICONS;
    use std::collections::HashMap;

    /// Parse `const <name> = Object.freeze({ "k": '<v>', ... });` line-wise.
    /// Values are quoted with ' (LUCIDE) or " (LUCIDE_ALIAS); the frozen
    /// table never contains its own quote char (the registry JS test asserts it).
    fn table(src: &str, name: &str) -> HashMap<String, String> {
        let head = format!("const {name} = Object.freeze({{");
        let start = src.find(&head).unwrap_or_else(|| panic!("ui/icons.js: no `{head}`"));
        let body = &src[start + head.len()..];
        let end = body.find("\n});").unwrap_or_else(|| panic!("ui/icons.js: `{name}` not closed"));
        let mut out = HashMap::new();
        for line in body[..end].lines().map(str::trim).filter(|l| !l.is_empty()) {
            let line = line.strip_suffix(',').unwrap_or(line);
            let (k, v) = line.split_once(": ").unwrap_or_else(|| panic!("bad row in {name}: {line}"));
            let k = k.trim_matches('"');
            let q = v.chars().next().expect("empty value");
            assert!(q == '\'' || q == '"', "{name}.{k}: unquoted value");
            let v = v.strip_prefix(q).and_then(|v| v.strip_suffix(q))
                .unwrap_or_else(|| panic!("{name}.{k}: unbalanced quotes"));
            assert!(!v.contains(q), "{name}.{k}: embedded quote");
            assert!(out.insert(k.to_string(), v.to_string()).is_none(), "{name}: duplicate key {k}");
        }
        assert!(!out.is_empty(), "{name} parsed empty");
        out
    }

    #[test]
    fn callout_icons_match_ui_icons_js() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../ui/icons.js");
        let src = std::fs::read_to_string(path).expect("read ui/icons.js");
        let lucide = table(&src, "LUCIDE");
        let alias = table(&src, "LUCIDE_ALIAS");
        assert!(!ICONS.is_empty());
        for (name, body) in ICONS {
            let key = alias.get(*name).map_or(*name, String::as_str);
            let js = lucide.get(key).unwrap_or_else(|| panic!("callout icon `{name}` missing from ui/icons.js LUCIDE"));
            assert_eq!(*body, js.as_str(), "callout.rs `{name}` drifted from ui/icons.js `{key}`");
        }
    }

    #[test]
    fn unknown_type_falls_back_to_pencil() {
        assert_eq!(super::icon_paths("no-such-icon"), ICONS.iter().find(|(n, _)| *n == "pencil").unwrap().1);
    }
}
