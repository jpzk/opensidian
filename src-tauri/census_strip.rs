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
//!   is removed, markers included. Inline, the release value follows the close
//!   marker joined by an operator so the census build stays valid JS:
//!   `EXPR + /*#/census*/""`, `X || /*#/census*/false` (checked).
//! - a line holding only `/*#census-fn*/` stubs the function declared on the
//!   NEXT line: that header must end in `{`; every line up to the first line
//!   that starts with the header's own indentation followed by `}` is replaced
//!   by `return "";`. Callers keep a valid name; it builds no token.
//! - ui/census.js (the token registry) is replaced by `CENSUS_JS_STUB`.
//! Then every first-party .js/.mjs loses its comments (`strip_comments`: the census is
//! documented in them, `[nmw:] ...`); license headers stay.
//! Afterwards no marker and no census token literal may remain
//! (`token_hits`); the strip fails closed (Err) otherwise.

use std::path::Path;

/// what a stripped bundle ships instead of ui/census.js (CENSUS_ON is read by main.js)
pub const CENSUS_JS_STUB: &str = "// SPDX-License-Identifier: GPL-3.0-or-later\n// census-rel: release build, the window-title census is not compiled in (src-tauri/census_strip.rs).\nconst CENSUS_ON = false;\nvar CENSUS = [];\n";

pub const OPEN: &str = "/*#census*/";
pub const CLOSE: &str = "/*#/census*/";
pub const FN: &str = "/*#census-fn*/";

/// #793: the update check's part of ui/, cut when the build has none (AUTO_UPDATE_FEATURE=false,
/// build.rs). Plain `OPEN ... CLOSE` regions: what is left without them must be valid JS.
pub const AU_OPEN: &str = "/*#auto-update*/";
pub const AU_CLOSE: &str = "/*#/auto-update*/";

/// what the embedded ui/ keeps
#[derive(Clone, Copy)]
pub struct Keep {
    pub census: bool,
    pub auto_update: bool,
}

/// cut every `/*#auto-update*/` region
pub fn cut_auto_update(src: &str) -> Result<String, String> {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(a) = rest.find(AU_OPEN) {
        let after = &rest[a + AU_OPEN.len()..];
        let b = after.find(AU_CLOSE).ok_or("an unterminated /*#auto-update*/ region")?;
        out.push_str(&rest[..a]);
        out.push_str(&after[..b].matches('\n').map(|_| "\n").collect::<String>()); // line numbers stay those of ui/
        rest = &after[b + AU_CLOSE.len()..];
    }
    out.push_str(rest);
    if out.contains("/*#auto-update") || out.contains("/*#/auto-update") {
        return Err("an auto-update marker survived the cut (nested, stray or misspelt marker)".into());
    }
    Ok(out)
}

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
        // the census build runs the source as is: an inline region whose close marker is
        // followed by its release value (`""`, `false`) must join it with an operator,
        // `EXPR + /*#/census*/""` / `X || /*#/census*/false`, or the unstripped JS is invalid
        let tail = &after[b + CLOSE.len()..];
        if tail.starts_with('"') || tail.starts_with('\'') || tail.starts_with("false") {
            let head = after[..b].trim_end();
            if !(head.ends_with('+') || head.ends_with("||")) {
                return Err(format!("an inline census region not joined to its release value: ...{}", &head[head.char_indices().rev().nth(39).map_or(0, |(i, _)| i)..]));
            }
        }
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
/// (e.g. `" [nmw:"`, `"[bases:"`), plus any `CENSUS.push(` registration.
/// Returns (1-based line, the token).
pub fn token_hits(text: &str) -> Vec<(usize, String)> {
    let mut hits = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.contains("CENSUS.push(") {
            hits.push((n + 1, "CENSUS.push(".to_string()));
        }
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
pub fn strip_tree(src: &Path, dst: &Path, keep: Keep) -> Result<usize, String> {
    strip_dir(src, src, dst, keep)
}

fn strip_dir(root: &Path, dir: &Path, dst: &Path, keep: Keep) -> Result<usize, String> {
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
            n += strip_dir(root, &p, &to, keep)?;
            continue;
        }
        let rel = p.strip_prefix(root).unwrap_or(&p);
        let vendor = rel.components().next().is_some_and(|c| c.as_os_str() == "vendor");
        if rel == Path::new("census.js") && !keep.census {
            std::fs::write(&to, CENSUS_JS_STUB).map_err(|e| format!("{}: {e}", to.display()))?;
        } else if is_script(&p) && !vendor {
            let s = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            let s = if keep.auto_update { s } else { cut_auto_update(&s).map_err(|e| format!("{}: {e}", rel.display()))? };
            if keep.census {
                std::fs::write(&to, s).map_err(|e| format!("{}: {e}", to.display()))?;
                n += 1;
                continue;
            }
            let t = strip_js(&s).map_err(|e| format!("{}: {e}", rel.display()))?;
            let js = matches!(p.extension().and_then(|e| e.to_str()), Some("js" | "mjs"));
            let t = if js { strip_comments(&t).map_err(|e| format!("{}: {e}", rel.display()))? } else { t };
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

/// drop the comments of a first-party script (the census docs live in them: `[nmw:] ...`),
/// keeping license headers (`SPDX-License-Identifier`, `@license`, `/*!`). A small JS lexer:
/// strings, template literals (with `${}` nesting) and regex literals pass through untouched; a
/// block comment leaves its newlines (line numbers stay those of ui/). Unterminated = Err.
pub fn strip_comments(src: &str) -> Result<String, String> {
    #[derive(Clone, Copy, PartialEq)]
    enum Prev { Start, Punct(char), Word(bool), Value }
    let b: Vec<char> = src.chars().collect();
    let (mut out, mut i, mut prev, mut line) = (String::with_capacity(src.len()), 0usize, Prev::Start, 1usize);
    let mut tpl: Vec<usize> = Vec::new(); // per open `${`: the brace depth inside it
    let keep = |c: &str| c.contains("SPDX-License-Identifier") || c.contains("@license") || c.starts_with("/*!");
    let kw = |w: &str| matches!(w, "return" | "typeof" | "instanceof" | "in" | "of" | "new" | "delete" | "void" | "throw" | "case" | "do" | "else" | "yield" | "await");
    // scan a template literal body from i (just after ` or the } closing a ${...}); returns at ` or ${
    fn tpl_body(b: &[char], mut i: usize, out: &mut String, line: &mut usize) -> Result<(usize, bool), String> {
        while i < b.len() {
            let c = b[i];
            out.push(c);
            if c == '\n' { *line += 1; }
            if c == '\\' && i + 1 < b.len() { out.push(b[i + 1]); if b[i + 1] == '\n' { *line += 1; } i += 2; continue; }
            if c == '`' { return Ok((i + 1, false)); }
            if c == '$' && b.get(i + 1) == Some(&'{') { out.push('{'); return Ok((i + 2, true)); }
            i += 1;
        }
        Err(format!("line {line}: unterminated template literal"))
    }
    while i < b.len() {
        let c = b[i];
        let n = b.get(i + 1).copied();
        if c == '/' && n == Some('/') {
            let e = (i..b.len()).find(|&k| b[k] == '\n').unwrap_or(b.len());
            let t: String = b[i..e].iter().collect();
            if keep(&t) { out.push_str(&t); }
            i = e;
            continue;
        }
        if c == '/' && n == Some('*') {
            let e = (i + 2..b.len().saturating_sub(1)).find(|&k| b[k] == '*' && b[k + 1] == '/').ok_or(format!("line {line}: unterminated comment"))?;
            let t: String = b[i..e + 2].iter().collect();
            let nl = t.matches('\n').count();
            if keep(&t) { out.push_str(&t); } else if nl == 0 { out.push(' '); } else { out.push_str(&"\n".repeat(nl)); }
            line += nl;
            i = e + 2;
            continue;
        }
        if c == '\'' || c == '"' {
            out.push(c);
            i += 1;
            loop {
                let d = *b.get(i).ok_or(format!("line {line}: unterminated string"))?;
                if d == '\n' { return Err(format!("line {line}: unterminated string")); }
                out.push(d);
                i += 1;
                if d == '\\' { let e = *b.get(i).ok_or("unterminated string")?; out.push(e); if e == '\n' { line += 1; } i += 1; continue; }
                if d == c { break; }
            }
            prev = Prev::Value;
            continue;
        }
        if c == '`' {
            out.push(c);
            let (j, open) = tpl_body(&b, i + 1, &mut out, &mut line)?;
            i = j;
            if open { tpl.push(0); prev = Prev::Punct('{'); } else { prev = Prev::Value; }
            continue;
        }
        if c == '/' {
            let re = match prev { Prev::Start => true, Prev::Punct(p) => !matches!(p, ')' | ']'), Prev::Word(k) => k, Prev::Value => false };
            if re {
                out.push(c);
                i += 1;
                let mut class = false;
                loop {
                    let d = *b.get(i).ok_or(format!("line {line}: unterminated regex"))?;
                    if d == '\n' { return Err(format!("line {line}: unterminated regex (a division read as a regex?)")); }
                    out.push(d);
                    i += 1;
                    match d {
                        '\\' => { out.push(*b.get(i).ok_or("unterminated regex")?); i += 1; }
                        '[' => class = true,
                        ']' => class = false,
                        '/' if !class => break,
                        _ => {}
                    }
                }
                while i < b.len() && b[i].is_ascii_alphabetic() { out.push(b[i]); i += 1; }
                prev = Prev::Value;
                continue;
            }
        }
        if c.is_alphanumeric() || c == '_' || c == '$' {
            let s = i;
            while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_' || b[i] == '$') { i += 1; }
            let w: String = b[s..i].iter().collect();
            out.push_str(&w);
            prev = Prev::Word(kw(&w));
            continue;
        }
        if c == '\n' { line += 1; }
        if let Some(d) = tpl.last_mut() {
            if c == '{' { *d += 1; }
            if c == '}' {
                if *d == 0 {
                    tpl.pop();
                    out.push('}');
                    let (j, open) = tpl_body(&b, i + 1, &mut out, &mut line)?;
                    i = j;
                    if open { tpl.push(0); prev = Prev::Punct('{'); } else { prev = Prev::Value; }
                    continue;
                }
                *d -= 1;
            }
        }
        out.push(c);
        if !c.is_whitespace() { prev = Prev::Punct(c); }
        i += 1;
    }
    if !tpl.is_empty() { return Err("unterminated ${ in a template literal".into()); }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn census_strip_drops_comments_not_code() {
        let s = |x: &str| strip_comments(x).unwrap();
        assert_eq!(s("a(); // [nmw:] doc\nb();"), "a(); \nb();");
        assert_eq!(s("a /* [x:]\n */ b"), "a \n b", "a block comment keeps its newlines");
        assert_eq!(s("// SPDX-License-Identifier: GPL-3.0-or-later\nx"), "// SPDX-License-Identifier: GPL-3.0-or-later\nx");
        assert_eq!(s("u = \"http://h/*x*/\"; v = '//';"), "u = \"http://h/*x*/\"; v = '//';", "comment marks inside strings stay");
        assert_eq!(s("r = /[/*]\\//g; d = a / b / c; // c"), "r = /[/*]\\//g; d = a / b / c; ", "regex vs division");
        assert_eq!(s("t = `a${ {k: 1}.k /* c */ }//${`n${x}`}`;"), "t = `a${ {k: 1}.k   }//${`n${x}`}`;", "template literals nest");
        assert_eq!(s("return /x\\/y/.test(s) // c"), "return /x\\/y/.test(s) ", "a regex after return");
        assert!(strip_comments("a = \"open").is_err());
        assert!(strip_comments("/* open").is_err());
        assert!(strip_comments("t = `${a").is_err());
    }

    #[test]
    fn census_strip_cuts_regions_inline_and_over_lines() {
        assert_eq!(strip_js("a = /*#census*/\" [x:\" + 1 + /*#/census*/\"\";").unwrap(), "a = \"\";");
        assert_eq!(strip_js("f = /*#census*/w.c === true || /*#/census*/false;").unwrap(), "f = false;");
        assert!(strip_js("a = /*#census*/\" [x:\" + 1/*#/census*/\"\";").is_err(), "adjacent literals in the census build");
        assert!(strip_js("if (/*#census*/w.c === true && /*#/census*/false) g();").is_err(), "census build would never run g");
        assert_eq!(strip_js("k();\n/*#census*/CENSUS.push(1);\n/*#/census*/m();\n").unwrap(), "k();\nm();\n");
        assert!(strip_js("/*#census*/ a").is_err(), "unterminated");
        assert!(strip_js("/*#census*/ /*#census*/ /*#/census*/").is_err(), "nested");
        assert!(strip_js("a /*#/census*/").is_err(), "close without open");
        assert!(strip_js("/*#census-fx*/").is_err(), "misspelt marker");
    }

    #[test]
    fn census_strip_stubs_marked_functions() {
        let js = "x();\n  /*#census-fn*/\n  function tok() {\n    return \" [t:\" + 1 + \"]\";\n  }\ny();\n";
        assert_eq!(strip_js(js).unwrap(), "x();\n  function tok() { return \"\";\n  }\ny();\n");
        let m = "/*#census-fn*/\nEd.aTok = () => {\n  if (q) {\n  }\n  return \" [a:\";\n};\n";
        assert_eq!(strip_js(m).unwrap(), "Ed.aTok = () => { return \"\";\n};\n", "the close is the header's own indentation, not a deeper one");
        assert!(strip_js("/*#census-fn*/\nfunction t() { // c\n}\n").is_err(), "header must end in {{");
        assert!(strip_js("/*#census-fn*/\n  function t() {\n").is_err(), "no close");
    }

    #[test]
    fn census_token_literals_are_found() {
        let h = |s: &str| token_hits(s).into_iter().map(|(_, t)| t).collect::<Vec<_>>();
        assert_eq!(h("t += \" [nmw:\" + a;"), vec!["[nmw:"]);
        assert_eq!(h("return \"[bases:\" + p; x = ' [erx:'; y = `[cvw:`"), vec!["[bases:", "[erx:", "[cvw:"]);
        assert_eq!(h("s = \" [gcv:\""), vec!["[gcv:"], "a token at the end of the line");
        assert!(h("search \"[key:]\"; \"[Function: \" + n; \"[a-z]\"; [buf:] in prose").is_empty());
        assert_eq!(h("if (typeof CENSUS !== \"undefined\") CENSUS.push(() => tok());"), vec!["CENSUS.push("], "a token registration left behind");
    }

    /// the REAL ui/ (tauri.conf.json build.frontendDist): the release strip must succeed, ship the
    /// census.js stub, keep every file, and leave none of the census tokens the harness reads —
    /// which the unstripped ui/ does carry (so this test bites).
    #[test]
    fn census_strip_ui_tree_leaves_no_census() {
        let conf = include_str!("tauri.conf.json");
        assert!(conf.contains(r#""frontendDist": "../ui""#), "build.rs strips ../ui: keep it in step with build.frontendDist");
        let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui");
        let out = PathBuf::from(env!("OUT_DIR")).join(format!("census-strip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&out);
        let n = strip_tree(&src, &out, Keep { census: false, auto_update: true }).unwrap_or_else(|e| panic!("release strip of ui/ fails: {e}"));
        let (mut files, mut before, mut after) = (0usize, String::new(), String::new());
        fn walk(d: &Path, f: &mut dyn FnMut(&Path)) {
            for e in std::fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() { walk(&p, f) } else { f(&p) }
            }
        }
        walk(&src, &mut |p| { files += 1; if is_script(p) { before.push_str(&std::fs::read_to_string(p).unwrap_or_default()) } });
        walk(&out, &mut |p| { if is_script(p) { after.push_str(&std::fs::read_to_string(p).unwrap_or_default()) } });
        assert_eq!(n, files, "every ui/ file is in the stripped bundle");
        assert_eq!(std::fs::read_to_string(out.join("census.js")).unwrap(), CENSUS_JS_STUB);
        assert!(out.join("index.html").is_file());
        for tok in ["[buf:", "[erx:", "[nmw:", "[cvw:", "[gcv:", "CENSUS.push(() =>", "__OS_CENSUS", "/*#census"] {
            assert!(before.contains(tok), "{tok} must be in the unstripped ui/ (else this check proves nothing)");
            assert!(!after.contains(tok), "{tok} survived the release strip");
        }
        assert!(token_hits(&after).is_empty());
        let _ = std::fs::remove_dir_all(&out);
    }

    /// #793: both builds of a region are valid, a broken marker stops the build
    #[test]
    fn auto_update_cut_takes_the_region_and_refuses_a_broken_one() {
        assert_eq!(cut_auto_update("a = (b) /*#auto-update*/ + c /*#/auto-update*/;").unwrap(), "a = (b) ;");
        assert_eq!(cut_auto_update("x();\n/*#auto-update*/\nupd();\n/*#/auto-update*/\ny();\n").unwrap(), "x();\n\n\n\ny();\n", "line numbers stay");
        for bad in ["/*#auto-update*/ x", "x /*#/auto-update*/", "/*#auto-update*/ a /*#auto-update*/ b /*#/auto-update*/ c /*#/auto-update*/", "/*#auto-updates*/ x"] {
            assert!(cut_auto_update(bad).is_err(), "{bad}");
        }
    }

    /// #793: the REAL ui/ without the update check: no command of src/updates.rs is called and none
    /// of its functions or state is left (nor used by what stays), while the full ui/ carries them
    #[test]
    fn auto_update_off_leaves_no_update_check_in_the_ui() {
        let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui");
        let out = PathBuf::from(env!("OUT_DIR")).join(format!("auto-update-cut-test-{}", std::process::id()));
        for census in [false, true] {
            let _ = std::fs::remove_dir_all(&out);
            strip_tree(&ui, &out, Keep { census, auto_update: false }).unwrap_or_else(|e| panic!("the cut of ui/ fails: {e}"));
            let (before, after) = (std::fs::read_to_string(ui.join("main.js")).unwrap(), std::fs::read_to_string(out.join("main.js")).unwrap());
            for w in ["update_check", "update_auto", "update_dismiss", "updAuto", "updToast", "sUpd", "sCheckUpdates", "UPD_AUTO_DELAY", "updateAuto"] {
                assert!(before.contains(w), "{w} must be in ui/main.js (else this check proves nothing)");
                assert!(!after.contains(w), "{w} survived the cut (census {census})");
            }
            assert!(after.contains("help: () => sOpenExt(") && after.contains("async function enterVault()"));
        }
        let _ = std::fs::remove_dir_all(&out);
    }
}
