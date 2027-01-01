// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! #732: the value build.rs hands Tauri as `build.frontendDist` for a release
//! build (std only). Used by build.rs and unit-tested from main.rs.
//!
//! Tauri tries that value as a URL first and as a directory second, and for a
//! URL it embeds NO assets, without an error. An absolute Windows path is a URL
//! to it (`D:\a\ui` = scheme `d`), so 1.0 shipped without its UI. The value is
//! therefore always relative, starting with `./` or `../`, and anything that
//! would still read as a URL is an error, which fails the build.
//!
//! Plain string code, no std::path: the Windows cases run on every OS.

/// does Tauri read `v` as a URL? Conservative: true for any `scheme:` prefix
/// (after the leading blanks and the tabs/newlines a URL parser drops)
pub fn reads_as_url(v: &str) -> bool {
    let v: String = v.trim_start_matches(|c: char| c <= ' ').chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
    v.split_once(':').is_some_and(|(s, _)| {
        s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    })
}

/// an absolute path as (root, components, is it a Windows path)
fn split(p: &str) -> Result<(String, Vec<&str>, bool), String> {
    let bad = || format!("{p}: not an absolute drive, UNC or Unix path");
    // canonicalize() answers \\?\D:\x and \\?\UNC\server\share\x on Windows
    let (unc, s) = if let Some(r) = p.strip_prefix(r"\\?\UNC\") {
        (true, r)
    } else if let Some(r) = p.strip_prefix(r"\\?\") {
        (false, r)
    } else if let Some(r) = p.strip_prefix(r"\\") {
        (true, r)
    } else {
        (false, p)
    };
    let win = |c: char| c == '\\' || c == '/';
    let b = s.as_bytes();
    let (root, rest, is_win) = if unc {
        let mut it = s.splitn(3, win);
        match (it.next(), it.next()) {
            (Some(h), Some(d)) if !h.is_empty() && !d.is_empty() => (format!(r"\\{h}\{d}").to_ascii_lowercase(), it.next().unwrap_or(""), true),
            _ => return Err(bad()),
        }
    } else if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && win(b[2] as char) {
        (s[..2].to_ascii_uppercase(), &s[3..], true)
    } else if s.len() == p.len() && s.starts_with('/') {
        ("/".into(), &s[1..], false)
    } else {
        return Err(bad());
    };
    let parts: Vec<&str> = rest.split(|c: char| if is_win { win(c) } else { c == '/' }).filter(|c| !c.is_empty() && *c != ".").collect();
    if parts.contains(&"..") {
        return Err(format!("{p}: contains '..'"));
    }
    Ok((root, parts, is_win))
}

/// `target` relative to `base` (both absolute), with `/` separators
pub fn relative(base: &str, target: &str) -> Result<String, String> {
    let ((br, b, win), (tr, t, _)) = (split(base)?, split(target)?);
    if br != tr {
        return Err(format!(
            "{target} is on {tr}, the source {base} is on {br}: there is no relative path between two drives, and Tauri would read \
             the absolute one as a URL and embed no UI (#732). Set CARGO_TARGET_DIR to a directory on {br}"
        ));
    }
    let same = b.iter().zip(&t).take_while(|(x, y)| if win { x.eq_ignore_ascii_case(y) } else { x == y }).count();
    let up = "../".repeat(b.len() - same);
    let v = format!("{}{}", if up.is_empty() { "./" } else { &up }, t[same..].join("/"));
    if reads_as_url(&v) {
        return Err(format!("frontendDist {v:?} reads as a URL: Tauri would embed no UI (#732)"));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::utils::config::FrontendDist;

    /// what Tauri itself makes of the value
    fn is_dir(v: &str) -> bool {
        match serde_json::from_value::<FrontendDist>(serde_json::json!(v)).unwrap() {
            FrontendDist::Directory(_) => true,
            FrontendDist::Url(_) => false,
            o => panic!("{v}: {o}"),
        }
    }

    const SRC: &str = r"D:\a\opensidian\opensidian\src-tauri";

    #[test]
    fn frontend_dist_is_relative_and_a_directory_to_tauri() {
        for (base, target, want) in [
            // the 1.0 release build
            (SRC, r"D:\a\opensidian\opensidian\src-tauri\target\release\build\opensidian-1f\out\ui-release", "./target/release/build/opensidian-1f/out/ui-release"),
            (r"\\?\D:\a\src-tauri", r"\\?\D:\a\src-tauri\target\ui-release", "./target/ui-release"),
            (r"\\?\D:\a\src-tauri", r"d:/A/target/ui-release", "../target/ui-release"),
            (r"C:\src\src-tauri", r"C:\t\ui-release", "../../t/ui-release"),
            (r"C:\src-tauri", r"C:\", "../"),
            (r"\\srv\share\o\src-tauri", r"\\?\UNC\SRV\Share\o\target\ui-release", "../target/ui-release"),
            ("/home/u/o/src-tauri", "/home/u/o/src-tauri/target/ui-release", "./target/ui-release"),
            ("/home/u/o/src-tauri", "/var/tmp/t/ui-release", "../../../../var/tmp/t/ui-release"),
            ("/o/src-tauri", "/o/src-tauri/d:/ui-release", "./d:/ui-release"),
            ("/o/src-tauri", "/o/src-tauri", "./"),
        ] {
            let v = relative(base, target).unwrap();
            assert_eq!(v, want, "{base} -> {target}");
            assert!(is_dir(&v), "{v}: Tauri must read a directory");
        }
    }

    #[test]
    fn frontend_dist_without_a_relative_path_is_an_error() {
        let e = relative(SRC, r"C:\cargo-target\release\ui-release").unwrap_err();
        assert!(e.contains("CARGO_TARGET_DIR") && e.contains("on D:"), "{e}");
        for (b, t) in [
            (r"\\srv\a\x", r"\\srv\b\x"),
            (SRC, r"\\srv\a\x"),
            (SRC, "/d/a/target"),
            (SRC, r"target\ui-release"),
            (SRC, r"D:target"),
            (SRC, r"\\?\Volume{0-1}\target"),
            (SRC, r"D:\a\..\target"),
            (SRC, ""),
        ] {
            assert!(relative(b, t).is_err(), "{b} -> {t}");
        }
    }

    #[test]
    fn frontend_dist_url_check_covers_what_tauri_reads_as_a_url() {
        // the values that embedded nothing
        for v in [r"D:\a\ui-release", "D:/a/ui-release", r"d:\ui", "d:ui", " D:\\ui", "D\t:\\ui", "https://example.org", "a+b.c-1:x"] {
            assert!(!is_dir(v), "{v:?}: Tauri reads a URL");
            assert!(reads_as_url(v), "{v:?}");
        }
        for v in ["../ui", "./D:/ui", "/home/u/ui", r"\\?\D:\ui", "target/ui", "1d:/ui", ":ui", ""] {
            assert!(is_dir(v), "{v:?}: Tauri reads a directory");
            assert!(!reads_as_url(v), "{v:?}");
        }
    }
}
