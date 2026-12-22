// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! census-rel: the build-time strip of the window-title census out of the
//! embedded ui/ (std only, no dependency). Used by build.rs for every build
//! WITHOUT the census (release without the `census` feature) and by the unit
//! test in main.rs that strips the real ui/ tree on every `cargo test`.
//!
//! ui/ has no bundler, so the "define + dead-code elimination" is done here,
//! on three source markers (all plain comments: a census build runs ui/ as is):
//! - `/*#census*/ ... /*#/census*/` — the text between (inline or over lines)
//!   is removed, markers included.
//! - a line holding only `/*#census-fn*/` stubs the function declared on the
//!   NEXT line: that header must end in `{`; every line up to the first line
//!   that starts with the header's own indentation followed by `}` is replaced
//!   by `return "";`. Callers keep a valid name; it builds no token.
//! - ui/census.js (the token registry) is replaced by `CENSUS_JS_STUB`.
//! Afterwards no marker and no census token literal may remain
//! (`token_hits`); the strip fails closed (Err) otherwise.

use std::path::Path;

/// what a stripped bundle ships instead of ui/census.js (CENSUS_ON is read by main.js)
pub const CENSUS_JS_STUB: &str = "// SPDX-License-Identifier: GPL-3.0-or-later\n// census-rel: release build, the window-title census is not compiled in (src-tauri/census_strip.rs).\nconst CENSUS_ON = false;\nvar CENSUS = [];\n";

pub const OPEN: &str = "/*#census*/";
pub const CLOSE: &str = "/*#/census*/";
pub const FN: &str = "/*#census-fn*/";

/// stub every `/*#census-fn*/` function, then cut every `/*#census*/` region
pub fn strip_js(src: &str) -> Result<String, String> {
    let stubbed = stub_fns(src)?;
    let cut = cut_regions(&stubbed)?;
    if cut.contains("/*#census") || cut.contains("/*#/census") {
        return Err("a census marker survived the strip (stray or misspelt marker)".into());
    }
    Ok(cut)
}

fn stub_fns(src: &str) -> Result<String, String> {
    let lines: Vec<&str> = src.split_inclusive('\n').collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim() != FN {
            out.push_str(lines[i]);
            i += 1;
            continue;
        }
        let at = i + 1;
        let head = *lines.get(i + 1).ok_or_else(|| format!("line {at}: {FN} on the last line"))?;
        let body = head.trim_end();
        if !body.ends_with('{') {
            return Err(format!("line {}: the header after {FN} must end in '{{'", at + 1));
        }
        let ind = &head[..head.len() - head.trim_start().len()];
        let close = (i + 2..lines.len())
            .find(|&k| lines[k].strip_prefix(ind).is_some_and(|r| r.starts_with('}')))
            .ok_or_else(|| format!("line {}: no closing '}}' at the header's indentation", at + 1))?;
        out.push_str(body);
        out.push_str(" return \"\";\n");
        out.push_str(lines[close]);
        i = close + 1;
    }
    Ok(out)
}

fn cut_regions(src: &str) -> Result<String, String> {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(a) = rest.find(OPEN) {
        let after = &rest[a + OPEN.len()..];
        let b = after.find(CLOSE).ok_or("an unterminated /*#census*/ region")?;
        if after[..b].contains(OPEN) {
            return Err("nested /*#census*/ regions".into());
        }
        out.push_str(&rest[..a]);
        rest = &after[b + CLOSE.len()..];
    }
    if rest.contains(CLOSE) {
        return Err("a /*#/census*/ without its opening marker".into());
    }
    out.push_str(rest);
    Ok(out)
}

/// census token literals left in a text: a quote, an optional space, then
/// `[name:` with a lower-case name and NOT the search syntax `[name:]`
/// (e.g. `" [nmw:"`, `"[bases:"`). Returns (1-based line, the token).
pub fn token_hits(text: &str) -> Vec<(usize, String)> {
    let mut hits = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let b = line.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if matches!(b[i], b'"' | b'\'' | b'`') {
                let mut j = i + 1;
                if b.get(j) == Some(&b' ') {
                    j += 1;
                }
                if b.get(j) == Some(&b'[') && b.get(j + 1).is_some_and(|c| c.is_ascii_lowercase()) {
                    let mut k = j + 2;
                    while b.get(k).is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_' || *c == b'-') {
                        k += 1;
                    }
                    if b.get(k) == Some(&b':') && b.get(k + 1) != Some(&b']') {
                        hits.push((n + 1, line[j..=k].to_string()));
                    }
                }
            }
            i += 1;
        }
    }
    hits
}

/// is this file stripped (JS / HTML under ui/), copied verbatim, or replaced
fn is_script(p: &Path) -> bool {
    matches!(p.extension().and_then(|e| e.to_str()), Some("js" | "mjs" | "html"))
}

/// copy `src` (ui/) to `dst`, stripping every first-party script; vendor/ is
/// third-party and copied verbatim (it carries no marker and no census).
/// Returns the number of files written.
pub fn strip_tree(src: &Path, dst: &Path) -> Result<usize, String> {
    strip_dir(src, src, dst)
}

fn strip_dir(root: &Path, dir: &Path, dst: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    let mut ents: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    ents.sort_by_key(|e| e.file_name());
    let mut n = 0;
    for e in ents {
        let p = e.path();
        let to = dst.join(e.file_name());
        let ft = e.file_type().map_err(|e| format!("{}: {e}", p.display()))?;
        if ft.is_dir() {
            n += strip_dir(root, &p, &to)?;
            continue;
        }
        let rel = p.strip_prefix(root).unwrap_or(&p);
        let vendor = rel.components().next().is_some_and(|c| c.as_os_str() == "vendor");
        if rel == Path::new("census.js") {
            std::fs::write(&to, CENSUS_JS_STUB).map_err(|e| format!("{}: {e}", to.display()))?;
        } else if is_script(&p) && !vendor {
            let s = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            let t = strip_js(&s).map_err(|e| format!("{}: {e}", rel.display()))?;
            if let Some((l, tok)) = token_hits(&t).into_iter().next() {
                return Err(format!("{}:{l}: census token {tok} outside a /*#census*/ region", rel.display()));
            }
            std::fs::write(&to, t).map_err(|e| format!("{}: {e}", to.display()))?;
        } else {
            std::fs::copy(&p, &to).map_err(|e| format!("{}: {e}", p.display()))?;
        }
        n += 1;
    }
    Ok(n)
}
