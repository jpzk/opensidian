// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* themes — vault CSS themes and snippets, the platform-neutral half of the desktop's
   src-tauri themefs.rs (goal wasm-gaps). Themes and snippets are FILES IN THE VAULT, in
   Obsidian's format (docs/themefs/DESIGN.md, recon docs/recon-themes T1-T8):
     .obsidian/themes/<Name>/manifest.json + theme.css   (listed by the oracle predicate)
     .obsidian/snippets/<label>.css                       (top-level *.css only)
     .obsidian/appearance.json  cssTheme / enabledCssSnippets
   What lives here, used by BOTH the desktop (src-tauri themefs.rs, which keeps its fd-based
   no-follow reads and its atomic write) and the web backend (crates/web, over OPFS):
   - the appearance.json key rules (css_theme_of, enabled_snippets_of, set_css_theme_in, snippet_toggle)
   - the name rules (check_snippet_label, check_theme_name) and the listing predicates
     (snippet_labels, theme candidates + theme_verdict, the five R6 exclusion strings)
   - THE CSS SANITIZER (sanitize_css, the mask policy R4X.4) + the generated alias bridge and
     derived-default sheets. Every stylesheet a vault hands the page goes through sanitize_css,
     on every platform: one implementation, so the rules cannot drift.
   - async *_v functions over the core Vault trait: the web backend's theme/snippet commands.
   The remote-load rule (no @import / url() fetch leaves the page) is the page CSP's
   (style-src 'self' 'unsafe-inline'; img-src/font-src without remote origins), identical in
   tauri.conf.json and scripts/web-build.sh; the sanitizer does not rewrite urls. */
use serde_json::{Map, Value};

use crate::appearance;
use crate::vault::{ErrKind, Vault};

/// desktop vaultfs::CSS_MAX: the largest theme.css / snippet the loader reads
pub const CSS_MAX: u64 = 8 * 1024 * 1024;
/// desktop vaultfs::CFG_MAX: the largest config JSON (manifest.json, appearance.json) read
pub const CFG_MAX: u64 = 4 * 1024 * 1024;
pub const THEMES_DIR: &str = ".obsidian/themes";
pub const SNIPPETS_DIR: &str = ".obsidian/snippets";

// ---------------------------------------------------------------------------
// appearance.json keys WE author (T2/T3): cssTheme, enabledCssSnippets

/// `cssTheme`: the active theme's DIRECTORY name; `""` or absent = no choice recorded
pub fn css_theme_of(m: &Map<String, Value>) -> String {
    m.get("cssTheme").and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
}

/// `enabledCssSnippets`: pane labels (basename minus `.css`), enable order; absent = none
pub fn enabled_snippets_of(m: &Map<String, Value>) -> Vec<String> {
    match m.get("enabledCssSnippets") {
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        _ => Vec::new(),
    }
}

/// write `cssTheme` (preserve_order keeps an existing key's position, appends a new one)
pub fn set_css_theme_in(m: &mut Map<String, Value>, name: &str) {
    m.insert("cssTheme".into(), Value::String(name.into()));
}

/// Toggle one snippet label (T3 RESULT 3): enabling APPENDS, disabling REMOVES the entry,
/// enabling twice is one entry, the last disable leaves the key as `[]`. false = nothing
/// changed (already enabled): the caller writes nothing.
pub fn snippet_toggle(m: &mut Map<String, Value>, label: &str, on: bool) -> bool {
    let mut list: Vec<Value> = match m.get("enabledCssSnippets") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    let present = list.iter().any(|v| v.as_str() == Some(label));
    if on && !present {
        list.push(Value::String(label.into()));
    } else if !on {
        list.retain(|v| v.as_str() != Some(label));
    } else {
        return false;
    }
    m.insert("enabledCssSnippets".into(), Value::Array(list));
    true
}

// ---------------------------------------------------------------------------
// names: a label / theme name is a LISTING result, never a path

fn traversal_shaped(s: &str) -> bool {
    s.is_empty() || s.starts_with('.') || s.contains('/') || s.contains('\\') || s.contains('\0')
}

/// a snippet label may only name `.obsidian/snippets/<label>.css` (refused loudly otherwise)
pub fn check_snippet_label(label: &str) -> Result<(), String> {
    if traversal_shaped(label) {
        return Err(format!("snippet label {label:?} refused: not a top-level snippet name"));
    }
    Ok(())
}

/// a theme name may only name `.obsidian/themes/<name>/theme.css` (refused loudly otherwise)
pub fn check_theme_name(name: &str) -> Result<(), String> {
    if traversal_shaped(name) {
        return Err(format!("theme name {name:?} refused: not a theme directory name"));
    }
    Ok(())
}

/// vault-relative path of a snippet (label checked)
pub fn snippet_rel(label: &str) -> Result<String, String> {
    check_snippet_label(label)?;
    Ok(format!("{SNIPPETS_DIR}/{label}.css"))
}

/// vault-relative path of a theme's stylesheet (name checked)
pub fn theme_rel(name: &str) -> Result<String, String> {
    check_theme_name(name)?;
    Ok(format!("{THEMES_DIR}/{name}/theme.css"))
}

/// The snippet listing rule (T3 RESULT 2): top-level `*.css` only — regular files, no
/// dotfiles, exact-case `.css`, label = basename minus `.css`; sorted bytewise.
/// `entries` = (name, is a regular file) of `.obsidian/snippets`.
pub fn snippet_labels(entries: impl IntoIterator<Item = (String, bool)>) -> Vec<String> {
    let mut out: Vec<String> = entries
        .into_iter()
        .filter(|(_, file)| *file)
        .map(|(n, _)| n)
        .filter(|n| !n.starts_with('.'))
        .filter_map(|n| n.strip_suffix(".css").map(str::to_string))
        .collect();
    out.sort();
    out
}

/// One excluded theme directory: which dir, which file the reason is about,
/// the oracle's reason string, and the R6 loud message shown to the user.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ThemeExcluded {
    pub dir: String,
    pub file: String,
    pub reason: String,
    pub message: String,
}

/// The scan: what the picker lists (dir names, == manifest names by the
/// predicate) and what it renders inert-with-reason (DESIGN §9).
#[derive(Debug, Default, serde::Serialize)]
pub struct ThemesScan {
    pub listed: Vec<String>,
    pub excluded: Vec<ThemeExcluded>,
}

impl ThemesScan {
    /// record one candidate's verdict (theme_verdict)
    pub fn add(&mut self, dir: String, why: Option<(&str, String)>) {
        match why {
            None => self.listed.push(dir),
            Some((file, reason)) => self.excluded.push(ThemeExcluded {
                message: theme_excluded_message(&dir, &reason),
                dir,
                file: file.into(),
                reason,
            }),
        }
    }
    /// `listed` and `excluded` each sorted bytewise (deterministic)
    pub fn sorted(mut self) -> Self {
        self.listed.sort();
        self.excluded.sort_by(|a, z| a.dir.cmp(&z.dir));
        self
    }
}

/// The R6 message for one excluded theme dir, in ONE place.
pub fn theme_excluded_message(dir: &str, reason: &str) -> String {
    format!("theme {dir}: {reason}")
}

/// jq's view of `.name` (the oracle's json_get): a string as-is, any other value as its
/// compact JSON; absent or empty is "no name".
pub fn manifest_name(m: &Map<String, Value>) -> Option<String> {
    let s = match m.get("name")? {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    (!s.is_empty()).then_some(s)
}

/// Is a `themes/*` entry a candidate? A sh glob: no dotfiles; not valid UTF-8 (lossy
/// U+FFFD) is never listed; only a REAL directory (a symlink or file is silently not one).
pub fn theme_candidate(name: &str, is_dir: bool) -> bool {
    !name.contains('\u{fffd}') && !name.starts_with('.') && is_dir
}

/// what is at `<theme>/theme.css`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CssAt {
    File,
    Symlink,
    Missing,
}

/// The oracle's predicate for ONE candidate directory, first-reason-wins in the oracle's
/// order: manifest shape, then name, then theme.css presence. `manifest`: None = no plain
/// manifest.json file; Some(None) = present but unreadable; Some(Some(text)). `css` is only
/// asked when the manifest passed. None = LISTED; Some((file, reason)) = excluded.
pub fn theme_verdict(dir: &str, manifest: Option<Option<&str>>, css: impl FnOnce() -> CssAt) -> Option<(&'static str, String)> {
    let Some(text) = manifest else {
        return Some(("manifest.json", "no manifest.json".into()));
    };
    match text.and_then(|s| serde_json::from_str::<Value>(s).ok()).and_then(|v| v.as_object().cloned()) {
        None => return Some(("manifest.json", "manifest.json does not parse".into())),
        Some(obj) => match manifest_name(&obj) {
            None => return Some(("manifest.json", "manifest has no \"name\"".into())),
            Some(name) if name != dir => return Some(("manifest.json", format!("name \"{name}\" != directory \"{dir}\""))),
            Some(_) => {}
        },
    }
    match css() {
        CssAt::File => None,
        CssAt::Symlink => Some(("theme.css", "theme.css is a symlink (not followed)".into())),
        CssAt::Missing => Some(("theme.css", "no theme.css".into())),
    }
}

// ---------------------------------------------------------------------------
// loading: the bytes a vault hands the page, ALWAYS through sanitize_css

/// the file a theme's errors name: `theme <name>/theme.css`
pub fn theme_file(name: &str) -> String {
    format!("theme {name}/theme.css")
}

/// the file a snippet's errors and notices name: `snippet <label>.css`
pub fn snippet_origin(label: &str) -> String {
    format!("snippet {label}.css")
}

/// Sanitize a theme's css for injection. Ok = (css, Some(loud message) when mask
/// declarations were stripped — R4X.4); Err = the R6-loud refusal naming the FILE. `quiet` =
/// a bundled theme still exactly as shipped (desktop builtins::is_pinned): stripped the same
/// way, no notice.
pub fn finish_theme(name: &str, src: &str, quiet: bool) -> Result<(String, Option<String>), String> {
    let s = sanitize_css(src).map_err(|e| format!("{}: {e}", theme_file(name)))?;
    let msg = (s.stripped > 0 && !quiet).then(|| mask_strip_message(&format!("theme {name}"), s.stripped));
    Ok((s.css, msg))
}

/// Sanitize one snippet for injection (finish_theme's contract, `snippet <label>.css` origin).
pub fn finish_snippet(label: &str, src: &str) -> Result<(String, Option<String>), String> {
    let origin = snippet_origin(label);
    let s = sanitize_css(src).map_err(|e| format!("{origin}: {e}"))?;
    let msg = (s.stripped > 0).then(|| mask_strip_message(&origin, s.stripped));
    Ok((s.css, msg))
}

/// The theme_css / snippet_css answer (the desktop command's shape).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct VaultCss {
    pub css: String,
    pub message: Option<String>,
    pub bridge: Option<String>,
    /// goal overlaytheme: the derived-default sheet, themes only (#vault-derivdef)
    pub derivdef: Option<String>,
}

impl VaultCss {
    /// a theme: the bridge and the derived defaults are generated from the SAME sanitized
    /// bytes the page is about to inject (they can never describe another file)
    pub fn theme((css, message): (String, Option<String>)) -> Self {
        let bridge = Some(bridge_css(&css));
        let derivdef = Some(derived_defaults_css(&css));
        VaultCss { css, message, bridge, derivdef }
    }
    pub fn snippet((css, message): (String, Option<String>)) -> Self {
        VaultCss { css, message, bridge: None, derivdef: None }
    }
}

// ---------------------------------------------------------------------------
// item 8: the R4 MINIMAL alias bridge (DESIGN §7) — GENERATED, never static.
//
// A vault theme is Obsidian-format CSS: it declares Obsidian's custom properties
// (`--background-primary`, ...) on `.theme-dark`/`.theme-light`. Our CHROME
// paints from our own tokens (`--bg-base`, `--text-chrome`, ...), so without
// a bridge such a theme moves the note column (which already reads those
// names, R15.14) but never the chrome. The bridge is ONE generated <style>
// (#vault-bridge, before #vault-theme — DESIGN §5) of alias rows
// `--ours: var(--theirs)` scoped to `body.theme-dark, body.theme-light`.
//
// WHY GENERATED (DESIGN §7): a static alias whose source name the theme
// never declares resolves the var() against OUR OWN `:root` values — at best
// a no-op, at worst (`--background-primary: var(--bg-base)` lives in
// style.css) a self-reference. So a row is emitted ONLY when the theme's
// sanitized CSS textually DECLARES the source name. No declared names → empty
// string → no element → the DOM is byte-identical to the palette baseline.
//
// WHY body AND NOT :root: the alias must LOSE to the theme for the source
// name and WIN over the palette for ours. Declarations land on different
// elements: palettes/`:root` set tokens on <html>; the bridge sets ours on
// <body>. An element's OWN declaration always beats an inherited one, and an
// inherited custom property arrives ALREADY RESOLVED (substitution happens
// per element, computed values inherit) — so `--bg-base: var(--background-
// primary)` on body cannot cycle through :root's `--background-primary:
// var(--bg-base)` on html: if the theme did not declare the name for the
// body's current class, the var() resolves to html's resolved value and the
// pixels simply stay the palette's (fail-safe in the benign direction).
//
// The scan runs on SANITIZED css with its comments blanked (comment_free:
// the sanitizer keeps style-settings `/* @settings */` blocks verbatim, and
// their YAML must not read as a declaration), so a commented-out declaration
// cannot match. A declaration inside a string
// ("--text-normal:" as content) can false-positive — same benign direction:
// the alias row resolves to the inherited palette value, no pixel moves.
// Custom property names are CASE-SENSITIVE (CSS Variables 1 §2), so the
// match is exact-case.

/// Theme property name → our chrome token(s). The MINIMAL set (DESIGN §7): enough to
/// make a real vault theme visibly move our chrome, each row a measured
/// surface (T5 RESULT 1, and iter-8's census of what Minimal 9.0.2 declares).
/// EVERY alias is a promise — the full T5 surface is a follow-up in
/// docs/themefs/README.md, deliberately NOT promised here.
pub const BRIDGE_ALIASES: &[(&str, &[&str])] = &[
    // the theme's base surface → body/main background (style.css: body{background})
    ("--background-primary", &["--bg-base"]),
    // the theme's sidebar surface → our sidebar AND ribbon (both are "secondary"
    // chrome surfaces; themes paint the ribbon from background-secondary too)
    ("--background-secondary", &["--bg-sidebar", "--bg-ribbon"]),
    // the theme's body ink → chrome ink (body{color:var(--text-chrome)})
    ("--text-normal", &["--text-chrome"]),
    ("--text-muted", &["--text-chrome-muted"]),
    // the theme's accent → the primary button chrome (content already reads
    // --interactive-accent directly; this moves the chrome side)
    ("--interactive-accent", &["--bg-button-primary"]),
    // the theme's titlebar → #wframe, via its dedicated hook: style.css paints
    // #wframe with var(--titlebar-bg, var(--bg-ribbon)) — undefined without
    // a bridge (fallback = the palette's ribbon), defined only here
    ("--titlebar-background-focused", &["--titlebar-bg"]),
];

/// `css` with every comment replaced by one space; strings are copied through
/// opaque (`content: "/*"` opens nothing). An unterminated comment blanks the
/// rest — sanitized input never has one, and blanking can only make `declares`
/// say no (the benign direction). Cut only at ASCII bytes: valid UTF-8 out.
pub fn comment_free(css: &str) -> String {
    let b = css.as_bytes();
    let n = b.len();
    let mut out: Vec<u8> = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        let c = b[i];
        if c == b'/' && i + 1 < n && b[i + 1] == b'*' {
            let mut j = i + 2;
            while j + 1 < n && !(b[j] == b'*' && b[j + 1] == b'/') {
                j += 1;
            }
            out.push(b' ');
            i = if j + 1 < n { j + 2 } else { n };
        } else if c == b'"' || c == b'\'' {
            out.push(c);
            let mut j = i + 1;
            while j < n {
                let d = b[j];
                if d == b'\\' && j + 1 < n {
                    out.push(d);
                    out.push(b[j + 1]);
                    j += 2;
                    continue;
                }
                out.push(d);
                j += 1;
                if d == c || d == b'\n' {
                    break;
                }
            }
            i = j;
        } else if c == b'\\' && i + 1 < n {
            out.push(c);
            out.push(b[i + 1]);
            i += 2;
        } else {
            out.push(c);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

/// Does `css` DECLARE custom property `name` (exact case)? A declaration is
/// the name at an identifier boundary followed by optional whitespace and
/// `:` — `var(--x)` (no colon) and `--x-alt:` (longer identifier) do not
/// match. Textual on purpose: both failure directions are benign (see above).
pub fn declares(css: &str, name: &str) -> bool {
    let css = &comment_free(css);
    let b = css.as_bytes();
    let ident = |c: u8| c == b'-' || c == b'_' || c == b'\\' || c.is_ascii_alphanumeric();
    let mut from = 0;
    while let Some(off) = css[from..].find(name) {
        let p = from + off;
        from = p + 1;
        if p > 0 && ident(b[p - 1]) {
            continue; // tail of a longer identifier
        }
        let mut j = p + name.len();
        if j < b.len() && ident(b[j]) {
            continue; // --background-primary-alt is not --background-primary
        }
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        if j < b.len() && b[j] == b':' {
            return true;
        }
    }
    false
}

/// Generate the bridge for one theme's SANITIZED css. Empty string = no
/// bridge element (the theme declares none of the aliased source names).
pub fn bridge_css(sanitized: &str) -> String {
    let mut rows = String::new();
    for (name, ours) in BRIDGE_ALIASES {
        if declares(sanitized, name) {
            for o in *ours {
                rows.push_str(&format!("  {o}: var({name});\n"));
            }
        }
    }
    if rows.is_empty() {
        String::new()
    } else {
        format!("body.theme-dark, body.theme-light {{\n{rows}}}\n")
    }
}

// ---------------------------------------------------------------------------
// goal overlaytheme: DERIVED DEFAULTS (#vault-derivdef) — generated, never static.
//
// Layer 3 of style.css now reads a few theme property names that ours never declares
// (docs/recon-overlaytheme R1 table, MAPPED rows): `--bg-elevated:
// var(--modal-background, #26263a)`. Obsidian itself defines those names from its
// base ramp — Q1 measured the chain `--modal-background` <- `--background-
// primary` (a theme that sets only --background-primary repaints Obsidian's
// palette, switcher, graph options and settings card). A third-party theme
// therefore usually declares the SOURCE and never the derived name, so
// without this sheet the var() falls back to our literal and nothing moves.
//
// This is NOT an alias row (the bridge's `--ours: var(--theirs)`): it declares
// one theme property from another, the derivation the theme format implies.
// It rides its own element so the bridge keeps meaning "alias rows" (census
// [vbridge:<n>] counts the bridge's var()s — a derived default is not one).
//
// A row is emitted ONLY when the theme DECLARES the source AND does NOT
// declare the target: a theme that sets --modal-background itself must win
// with its own value, and a theme that never sets the source must leave the
// fallback literal painting (R2: no theme -> no sheet -> DOM identical).
// Same textual `declares` test and the same benign failure direction as the
// bridge. Scope matches the bridge (body theme classes): the source resolves
// on <body>, where the theme's `.theme-dark/.theme-light` rule lands.

/// (target property, source property) — Q1 of docs/recon-overlaytheme.
pub const DERIVED_DEFAULTS: &[(&str, &str)] = &[
    // palette / switcher / graph options / settings card background
    ("--modal-background", "--background-primary"),
    // goal themematch: the tab strip and the title area paint from
    // --tab-container-background, which the theme format derives from
    // --background-secondary-alt (themelight audit: every theme that
    // declares the source expects its tab strip to follow it).
    ("--tab-container-background", "--background-secondary-alt"),
];

/// Generate the derived-default sheet for one theme's SANITIZED css. Empty
/// string = no element.
pub fn derived_defaults_css(sanitized: &str) -> String {
    let mut rows = String::new();
    for (target, source) in DERIVED_DEFAULTS {
        if declares(sanitized, source) && !declares(sanitized, target) {
            rows.push_str(&format!("  {target}: var({source});\n"));
        }
    }
    if rows.is_empty() {
        String::new()
    } else {
        format!("body.theme-dark, body.theme-light {{\n{rows}}}\n")
    }
}

// ---------------------------------------------------------------------------
// Part 2 (ledger item 3): the CSS sanitizer — the mask policy, R4X.4.
//
// The brick finding (docs/themecsp/README.md): an unloadable
// `-webkit-mask-image` makes ZERO network requests but silently composites
// the masked subtree to blank — the CSP cannot see it, so the LOADER must.
// Policy (DESIGN §6): any declaration whose property name, after comment
// removal and CSS-escape decoding, case-insensitively is `mask`, starts
// `mask-`, or starts `-webkit-mask`, is STRIPPED and counted; the caller
// surfaces mask_strip_message(). If the scanner cannot tokenize confidently
// (unclosed comment, unterminated string, unbalanced braces/parens, dangling
// escape, mask-shaped prelude) the FILE is REFUSED with Err("cannot parse
// safely: ...") — a parse we are not sure of is a strip we cannot promise.
//
// Scanner notes, each a deliberate decision:
// - comments become ONE SPACE (spec: a comment is a token boundary), so
//   `/*x*/mask-image` is still caught while `ma/**/sk-image` becomes the
//   invalid `ma sk-image` — which no browser applies either.
// - ONE exception: a style-settings block (`/*` + optional whitespace +
//   `@settings`) is kept VERBATIM when nothing but whitespace is pending in
//   the current segment, because obsidian-style-settings reads it back from
//   the injected sheet's text. It is cut where a browser ends it (the first
//   `*/`), so whatever follows a `*/` in its YAML is scanned as CSS like any
//   other byte; it never joins a declaration, so the deny predicate sees what
//   it saw before. Everywhere else a settings comment is a space, as above.
// - `;` inside parentheses does NOT end a declaration (unquoted
//   `url(data:image/svg+xml;base64,...)` is legal); a brace inside
//   parentheses is refused.
// - strings are opaque: `content: "}; mask: none"` strips nothing.
// - bytes ≥ 0x80 (multibyte UTF-8) never equal an ASCII structural byte, so
//   byte-wise scanning cannot split a code point; segments are cut only at
//   ASCII bytes, so every emitted slice is valid UTF-8.

/// Sanitizer output: the CSS to inject and how many declarations were cut.
#[derive(Debug)]
pub struct Sanitized {
    pub css: String,
    pub stripped: usize,
}

/// DESIGN §6's loud message, in ONE place. `origin` names the file for the
/// user, e.g. `theme Minimal` or `snippet custom-checkbox.css`.
pub fn mask_strip_message(origin: &str, n: usize) -> String {
    format!(
        "{origin}: stripped {n} mask declaration(s) — mask can blank the window (docs/themecsp R4X.4)"
    )
}

fn refuse(reason: &str) -> String {
    format!("cannot parse safely: {reason}")
}

/// The deny predicate, on a DECODED lower-cased property name.
pub fn is_mask_prop(p: &str) -> bool {
    p == "mask" || p.starts_with("mask-") || p.starts_with("-webkit-mask")
}

/// Decode CSS escapes in a property-name slice (`\6d ask` → `mask`,
/// `m\61 sk` → `mask`). None = an escape we cannot decode confidently
/// (dangling backslash, bad hex, invalid code point) — the caller refuses.
/// Bytes ≥ 0x80 map through as-is; they can never match the ASCII predicate.
fn decode_ident(raw: &[u8]) -> Option<String> {
    let n = raw.len();
    let mut out = String::new();
    let mut i = 0;
    while i < n {
        let c = raw[i];
        if c == b'\\' {
            i += 1;
            if i >= n {
                return None; // dangling escape
            }
            let start = i;
            while i < n && i - start < 6 && raw[i].is_ascii_hexdigit() {
                i += 1;
            }
            if i > start {
                let hex = std::str::from_utf8(&raw[start..i]).ok()?;
                let cp = u32::from_str_radix(hex, 16).ok()?;
                out.push(char::from_u32(cp)?);
                // one whitespace terminates a hex escape and is consumed
                if i < n && matches!(raw[i], b' ' | b'\t' | b'\n' | b'\r') {
                    i += 1;
                }
            } else {
                out.push(raw[i] as char); // literal escape: \m → m
                i += 1;
            }
        } else {
            out.push(c as char);
            i += 1;
        }
    }
    Some(out)
}

/// Property name of a candidate declaration segment: bytes before the first
/// UNESCAPED `:`, trimmed, escape-decoded, lower-cased. None if the segment
/// has no unescaped `:`. An escaped colon (`\:`) is identifier content, as in
/// CSS tokenization — never the name/value delimiter. Tailwind writes every
/// variant selector that way (`.hover\:tw-x:hover`); taking that `\:` as the
/// delimiter left a dangling `\` in the "name" and refused the whole file.
fn segment_prop(seg: &[u8]) -> Result<Option<String>, String> {
    let mut ci = None;
    let mut k = 0;
    while k < seg.len() {
        match seg[k] {
            b'\\' => k += 2, // the escaped byte (a `:` too) belongs to the ident
            b':' => {
                ci = Some(k);
                break;
            }
            _ => k += 1,
        }
    }
    let ci = match ci {
        Some(ci) => ci,
        None => return Ok(None),
    };
    let mut a = 0;
    let mut b = ci;
    while a < b && seg[a].is_ascii_whitespace() {
        a += 1;
    }
    while b > a && seg[b - 1].is_ascii_whitespace() {
        b -= 1;
    }
    let decoded = decode_ident(&seg[a..b])
        .ok_or_else(|| refuse("undecodable escape in property name"))?;
    Ok(Some(decoded.to_ascii_lowercase()))
}

/// Is a comment body (between `/*` and `*/`) a style-settings block —
/// optional whitespace, `@settings`, then whitespace or the end?
fn is_settings_comment(body: &[u8]) -> bool {
    let mut k = 0;
    while k < body.len() && body[k].is_ascii_whitespace() {
        k += 1;
    }
    let tag = b"@settings";
    body[k..].starts_with(tag) && body.get(k + tag.len()).map_or(true, |c| c.is_ascii_whitespace())
}

/// Sanitize one CSS file (theme.css or a snippet). Ok = the bytes to inject
/// plus the strip count (caller raises the loud message when > 0);
/// Err = REFUSE the whole file, loudly, reason inside (DESIGN §6 fail-closed).
pub fn sanitize_css(src: &str) -> Result<Sanitized, String> {
    let b = src.as_bytes();
    let n = b.len();
    let mut out: Vec<u8> = Vec::with_capacity(n);
    let mut seg: Vec<u8> = Vec::new(); // since the last { } or ;
    let mut depth: u32 = 0; // brace depth
    let mut paren: u32 = 0;
    let mut stripped = 0usize;

    // flush a candidate declaration: strip it (count) or emit it verbatim
    let flush = |seg: &mut Vec<u8>,
                 out: &mut Vec<u8>,
                 depth: u32,
                 stripped: &mut usize|
     -> Result<(), String> {
        if depth >= 1 {
            if let Some(p) = segment_prop(seg)? {
                if is_mask_prop(&p) {
                    *stripped += 1;
                    seg.clear();
                    return Ok(());
                }
            }
        }
        out.append(seg);
        Ok(())
    };

    let mut i = 0;
    while i < n {
        let c = b[i];
        match c {
            b'/' if i + 1 < n && b[i + 1] == b'*' => {
                let mut j = i + 2;
                let mut closed = false;
                while j + 1 < n {
                    if b[j] == b'*' && b[j + 1] == b'/' {
                        closed = true;
                        break;
                    }
                    j += 1;
                }
                if !closed {
                    return Err(refuse("unclosed comment"));
                }
                if is_settings_comment(&b[i + 2..j]) && seg.iter().all(|c| c.is_ascii_whitespace()) {
                    // a style-settings block between tokens: emitted verbatim. It
                    // ends at the FIRST `*/`, exactly where a browser ends it, and
                    // the pending segment holds only whitespace, so no declaration
                    // the deny predicate must see is split around it.
                    out.append(&mut seg);
                    out.extend_from_slice(&b[i..j + 2]);
                } else {
                    seg.push(b' '); // a comment is a token boundary
                }
                i = j + 2;
            }
            b'"' | b'\'' => {
                seg.push(c);
                let mut j = i + 1;
                loop {
                    if j >= n {
                        return Err(refuse("unterminated string"));
                    }
                    let d = b[j];
                    if d == b'\\' {
                        if j + 1 >= n {
                            return Err(refuse("dangling escape in string"));
                        }
                        seg.push(d);
                        seg.push(b[j + 1]);
                        j += 2;
                        continue;
                    }
                    if d == b'\n' {
                        return Err(refuse("newline inside string"));
                    }
                    seg.push(d);
                    j += 1;
                    if d == c {
                        break;
                    }
                }
                i = j;
            }
            b'(' => {
                paren += 1;
                seg.push(c);
                i += 1;
            }
            b')' => {
                if paren == 0 {
                    return Err(refuse("unbalanced parentheses: stray ')'"));
                }
                paren -= 1;
                seg.push(c);
                i += 1;
            }
            b'{' | b'}' | b';' if paren > 0 => {
                // `;` legally appears in unquoted data: urls; braces do not.
                if c == b';' {
                    seg.push(c);
                    i += 1;
                } else {
                    return Err(refuse("brace inside parentheses"));
                }
            }
            b'{' => {
                // prelude flush. FAIL CLOSED on a mask-shaped prelude
                // (`mask: {`) — nesting ambiguity we will not guess at.
                if let Some(p) = segment_prop(&seg)? {
                    if is_mask_prop(&p) {
                        return Err(refuse("ambiguous 'mask' before '{'"));
                    }
                }
                out.append(&mut seg);
                out.push(b'{');
                depth += 1;
                i += 1;
            }
            b'}' => {
                if depth == 0 {
                    return Err(refuse("unbalanced braces: stray '}'"));
                }
                flush(&mut seg, &mut out, depth, &mut stripped)?; // last decl may lack ';'
                out.push(b'}');
                depth -= 1;
                i += 1;
            }
            b';' => {
                seg.push(b';');
                flush(&mut seg, &mut out, depth, &mut stripped)?;
                i += 1;
            }
            b'\\' => {
                if i + 1 >= n {
                    return Err(refuse("dangling escape"));
                }
                seg.push(c);
                seg.push(b[i + 1]);
                i += 2;
            }
            _ => {
                seg.push(c);
                i += 1;
            }
        }
    }
    if depth != 0 {
        return Err(refuse("unbalanced braces at EOF"));
    }
    if paren != 0 {
        return Err(refuse("unbalanced parentheses at EOF"));
    }
    out.append(&mut seg); // depth-0 tail: whitespace/junk, applies to nothing
    Ok(Sanitized {
        css: String::from_utf8(out).map_err(|_| refuse("output not UTF-8"))?,
        stripped,
    })
}

// ---------------------------------------------------------------------------
// the commands over the core Vault trait (the web backend; the desktop keeps its fd reads)

/// read a vault file as UTF-8, refusing a directory or a file over `cap` BEFORE reading it
pub async fn read_capped(v: &dyn Vault, rel: &str, cap: u64) -> Result<String, String> {
    match v.stat(rel).await.map_err(|e| e.to_string())? {
        None => return Err(format!("NotFound: {rel}")),
        Some(m) if m.is_dir => return Err(format!("{rel} is a directory")),
        Some(m) if m.size > cap => return Err(format!("{rel} is over the {} MB limit", cap / 1048576)),
        Some(_) => {}
    }
    v.read_string(rel).await.map_err(|e| e.to_string())
}

/// appearance.json as the flat object: ABSENT = empty (every default); present but unreadable
/// or not a JSON object = Err (the caller must never write over it)
pub async fn appearance_v(v: &dyn Vault) -> Result<Map<String, Value>, String> {
    let body = match v.stat(appearance::APPEARANCE_REL).await {
        Ok(None) => return Ok(Map::new()),
        Err(e) if e.kind == ErrKind::NotFound => return Ok(Map::new()),
        _ => read_capped(v, appearance::APPEARANCE_REL, CFG_MAX).await.map_err(|e| format!("appearance.json unreadable: {e}"))?,
    };
    appearance::parse(Some(&body))
}

async fn write_appearance_v(v: &dyn Vault, m: &Map<String, Value>) -> Result<(), String> {
    v.mkdir(".obsidian").await.map_err(|e| e.to_string())?;
    v.write(appearance::APPEARANCE_REL, appearance::serialize(m).as_bytes()).await.map_err(|e| e.to_string())
}

/// get_css_theme (unreadable = "")
pub async fn css_theme_v(v: &dyn Vault) -> String {
    css_theme_of(&appearance_v(v).await.unwrap_or_default())
}

/// set_css_theme (an unreadable appearance.json is refused, never overwritten)
pub async fn set_css_theme_v(v: &dyn Vault, name: &str) -> Result<(), String> {
    let mut m = appearance_v(v).await?;
    set_css_theme_in(&mut m, name);
    write_appearance_v(v, &m).await
}

/// snippets_enabled (unreadable = none)
pub async fn enabled_snippets_v(v: &dyn Vault) -> Vec<String> {
    enabled_snippets_of(&appearance_v(v).await.unwrap_or_default())
}

/// set_snippet_enabled (no-change toggles write nothing)
pub async fn set_snippet_enabled_v(v: &dyn Vault, label: &str, on: bool) -> Result<(), String> {
    let mut m = appearance_v(v).await?;
    if !snippet_toggle(&mut m, label, on) {
        return Ok(());
    }
    write_appearance_v(v, &m).await
}

/// snippets_scan (absent snippets/ = silent normal: empty, nothing created)
pub async fn list_snippets_v(v: &dyn Vault) -> Vec<String> {
    match v.list(SNIPPETS_DIR).await {
        Ok(es) => snippet_labels(es.into_iter().map(|e| (e.name, !e.meta.is_dir))),
        Err(_) => Vec::new(),
    }
}

/// themes_scan (absent themes/ = silent normal). A browser vault has no symlinks: theme.css
/// is a File or Missing.
pub async fn themes_scan_v(v: &dyn Vault) -> ThemesScan {
    let Ok(es) = v.list(THEMES_DIR).await else { return ThemesScan::default() };
    let mut scan = ThemesScan::default();
    for e in es {
        if !theme_candidate(&e.name, e.meta.is_dir) {
            continue;
        }
        let m = format!("{THEMES_DIR}/{}/manifest.json", e.name);
        let c = format!("{THEMES_DIR}/{}/theme.css", e.name);
        let manifest = match v.stat(&m).await {
            Ok(Some(meta)) if !meta.is_dir => Some(read_capped(v, &m, CFG_MAX).await.ok()),
            _ => None,
        };
        let css = match v.stat(&c).await {
            Ok(Some(meta)) if !meta.is_dir => CssAt::File,
            _ => CssAt::Missing,
        };
        let why = theme_verdict(&e.name, manifest.as_ref().map(|o| o.as_deref()), || css);
        scan.add(e.name, why);
    }
    scan.sorted()
}

/// theme_css: read (capped) + sanitize + bridge + derived defaults. No bundled theme files
/// in a browser vault, so nothing is quiet.
pub async fn theme_css_v(v: &dyn Vault, name: &str) -> Result<VaultCss, String> {
    let rel = theme_rel(name)?;
    let src = read_capped(v, &rel, CSS_MAX).await.map_err(|e| format!("{}: cannot read: {e}", theme_file(name)))?;
    Ok(VaultCss::theme(finish_theme(name, &src, false)?))
}

/// snippet_css: read (capped) + sanitize
pub async fn snippet_css_v(v: &dyn Vault, label: &str) -> Result<VaultCss, String> {
    let rel = snippet_rel(label)?;
    let src = read_capped(v, &rel, CSS_MAX).await.map_err(|e| format!("{}: cannot read: {e}", snippet_origin(label)))?;
    Ok(VaultCss::snippet(finish_snippet(label, &src)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{block_ready, MemVault};

    fn put(v: &MemVault, p: &str, s: &str) {
        block_ready(v.write(p, s.as_bytes())).unwrap();
    }
    fn theme(v: &MemVault, dir: &str, manifest: Option<&str>, css: Option<&str>) {
        block_ready(v.mkdir(&format!("{THEMES_DIR}/{dir}"))).unwrap();
        if let Some(m) = manifest {
            put(v, &format!("{THEMES_DIR}/{dir}/manifest.json"), m);
        }
        if let Some(c) = css {
            put(v, &format!("{THEMES_DIR}/{dir}/theme.css"), c);
        }
    }

    #[test]
    fn sanitizer_strips_mask_and_refuses_unsafe_parses() {
        let s = sanitize_css("a{color:red;-webkit-mask-image:url(x.svg);mask:none}").unwrap();
        assert_eq!(s.css, "a{color:red;}");
        assert_eq!(s.stripped, 2);
        let e = sanitize_css("a{\\6d ask-image: url(x)}").unwrap();
        assert_eq!(e.stripped, 1, "escape-decoded names are caught");
        for bad in ["a{color:red", "a{content:\"x}", "/* open", "a{b:(c}", "a{}}"] {
            assert!(sanitize_css(bad).unwrap_err().starts_with("cannot parse safely:"), "{bad}");
        }
        // strings are opaque, data: urls keep their ';'
        let k = sanitize_css("a{content:\"};mask:none\";background:url(data:image/svg+xml;base64,AA)}").unwrap();
        assert_eq!(k.stripped, 0);
        assert!(is_mask_prop("-webkit-mask-box-image") && !is_mask_prop("masked"));
    }

    #[test]
    fn sanitizer_leaves_remote_loads_to_the_csp() {
        // documented contract: @import / url() pass through byte-identical (desktop and web
        // alike); the page CSP (no remote style/img/font origin) makes them inert
        let src = "@import url(\"https://example.invalid/x.css\");\nbody{background:url(https://example.invalid/i.png)}";
        assert_eq!(sanitize_css(src).unwrap().css, src);
    }

    #[test]
    fn bridge_and_derived_defaults_follow_declarations() {
        let css = "body.theme-dark{--background-primary:#000;--text-normal: #fff}";
        let b = bridge_css(css);
        assert!(b.contains("--bg-base: var(--background-primary);") && b.contains("--text-chrome: var(--text-normal);"));
        assert!(!b.contains("--bg-sidebar"));
        assert!(derived_defaults_css(css).contains("--modal-background: var(--background-primary);"));
        assert_eq!(bridge_css("a{color:var(--background-primary)}"), "");
        assert!(declares("x{--a :1}", "--a") && !declares("x{--ab:1}", "--a") && !declares("/* --a: */", "--a"));
    }

    #[test]
    fn appearance_keys_round_trip_like_the_desktop() {
        let v = MemVault::new();
        assert_eq!(block_ready(css_theme_v(&v)), "");
        assert!(block_ready(enabled_snippets_v(&v)).is_empty());
        put(&v, appearance::APPEARANCE_REL, "{\n  \"accentColor\": \"#aabbcc\",\n  \"cssTheme\": \"Old\"\n}");
        block_ready(set_css_theme_v(&v, "Minimal")).unwrap();
        block_ready(set_snippet_enabled_v(&v, "b", true)).unwrap();
        block_ready(set_snippet_enabled_v(&v, "a", true)).unwrap();
        block_ready(set_snippet_enabled_v(&v, "b", true)).unwrap(); // twice = one entry
        assert_eq!(
            block_ready(v.read_string(appearance::APPEARANCE_REL)).unwrap(),
            "{\n  \"accentColor\": \"#aabbcc\",\n  \"cssTheme\": \"Minimal\",\n  \"enabledCssSnippets\": [\n    \"b\",\n    \"a\"\n  ]\n}"
        );
        block_ready(set_snippet_enabled_v(&v, "b", false)).unwrap();
        block_ready(set_snippet_enabled_v(&v, "a", false)).unwrap();
        assert_eq!(block_ready(enabled_snippets_v(&v)), Vec::<String>::new());
        assert!(block_ready(v.read_string(appearance::APPEARANCE_REL)).unwrap().contains("\"enabledCssSnippets\": []"), "the key stays");
        assert_eq!(block_ready(css_theme_v(&v)), "Minimal");
        // a file we cannot parse is never written over
        put(&v, appearance::APPEARANCE_REL, "{broken");
        assert!(block_ready(set_css_theme_v(&v, "X")).unwrap_err().contains("refusing to touch it"));
        assert!(block_ready(set_snippet_enabled_v(&v, "a", true)).is_err());
        assert_eq!(block_ready(v.read_string(appearance::APPEARANCE_REL)).unwrap(), "{broken");
    }

    #[test]
    fn snippet_listing_and_loading() {
        let v = MemVault::new();
        assert!(block_ready(list_snippets_v(&v)).is_empty(), "absent dir = silent normal");
        assert!(block_ready(v.stat(SNIPPETS_DIR)).unwrap().is_none(), "nothing created");
        put(&v, ".obsidian/snippets/b.css", "a{color:red}");
        put(&v, ".obsidian/snippets/a.css", "a{mask:none;color:blue}");
        put(&v, ".obsidian/snippets/.hidden.css", "x{}");
        put(&v, ".obsidian/snippets/notes.txt", "x");
        put(&v, ".obsidian/snippets/UP.CSS", "x{}");
        put(&v, ".obsidian/snippets/dir.css/inner.css", "x{}");
        assert_eq!(block_ready(list_snippets_v(&v)), vec!["a", "b"]);
        let r = block_ready(snippet_css_v(&v, "a")).unwrap();
        assert_eq!(r.css, "a{color:blue}");
        assert_eq!(r.message.as_deref(), Some(mask_strip_message("snippet a.css", 1).as_str()));
        assert_eq!((r.bridge, r.derivdef), (None, None));
        for bad in ["", ".x", "../x", "a/b", "a\\b", "a\0"] {
            assert!(block_ready(snippet_css_v(&v, bad)).unwrap_err().contains("refused"), "{bad:?}");
        }
        assert!(block_ready(snippet_css_v(&v, "nope")).unwrap_err().starts_with("snippet nope.css: cannot read:"));
        put(&v, ".obsidian/snippets/broken.css", "a{");
        assert!(block_ready(snippet_css_v(&v, "broken")).unwrap_err().starts_with("snippet broken.css: cannot parse safely:"));
        // the cap is checked before the bytes are read
        put(&v, ".obsidian/snippets/big.css", &"a".repeat(CSS_MAX as usize + 1));
        assert!(block_ready(snippet_css_v(&v, "big")).unwrap_err().contains("limit"));
    }

    #[test]
    fn theme_scan_is_the_oracle_predicate() {
        let v = MemVault::new();
        assert!(block_ready(themes_scan_v(&v)).listed.is_empty());
        theme(&v, "Good", Some("{\"name\":\"Good\"}"), Some("body{--background-primary:#111}"));
        theme(&v, "NoMan", None, Some("x{}"));
        theme(&v, "BadJson", Some("{nope"), None);
        theme(&v, "NoName", Some("{\"version\":\"1\"}"), Some("x{}"));
        theme(&v, "Other", Some("{\"name\":\"Else\"}"), Some("x{}"));
        theme(&v, "NoCss", Some("{\"name\":\"NoCss\"}"), None);
        theme(&v, ".dot", Some("{\"name\":\".dot\"}"), Some("x{}"));
        put(&v, ".obsidian/themes/file.css", "x{}");
        let s = block_ready(themes_scan_v(&v));
        assert_eq!(s.listed, vec!["Good"]);
        let got: Vec<(&str, &str, &str)> = s.excluded.iter().map(|e| (e.dir.as_str(), e.file.as_str(), e.reason.as_str())).collect();
        assert_eq!(
            got,
            vec![
                ("BadJson", "manifest.json", "manifest.json does not parse"),
                ("NoCss", "theme.css", "no theme.css"),
                ("NoMan", "manifest.json", "no manifest.json"),
                ("NoName", "manifest.json", "manifest has no \"name\""),
                ("Other", "manifest.json", "name \"Else\" != directory \"Other\""),
            ]
        );
        assert_eq!(s.excluded[0].message, "theme BadJson: manifest.json does not parse");
        assert_eq!(theme_verdict("D", Some(Some("{\"name\":\"D\"}")), || CssAt::Symlink).unwrap().1, "theme.css is a symlink (not followed)");
        let r = block_ready(theme_css_v(&v, "Good")).unwrap();
        assert_eq!(r.css, "body{--background-primary:#111}");
        assert_eq!(r.message, None);
        assert!(r.bridge.unwrap().contains("--bg-base: var(--background-primary);"));
        assert!(r.derivdef.unwrap().contains("--modal-background"));
        assert!(block_ready(theme_css_v(&v, "../Good")).unwrap_err().contains("refused"));
        assert!(block_ready(theme_css_v(&v, "NoCss")).unwrap_err().starts_with("theme NoCss/theme.css: cannot read:"));
        // json shape the UI reads
        assert_eq!(serde_json::to_value(VaultCss::snippet(("c".into(), None))).unwrap(), serde_json::json!({"css": "c", "message": null, "bridge": null, "derivdef": null}));
    }
}
