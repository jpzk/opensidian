// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* goal qscreate: where the quick switcher creates the note it was asked for.
   Stock 1.13.7 black-box recon (/workspace/goal/qscreate/notes/stock.md, runs
   r1..r5), a drop-in contract, so every rule below is an OBSERVATION:
   - the typed text is cut at the first '#' (link-subpath semantics; '|' kept)
     and trimmed; nothing left = nothing created.
   - '\' or ':' anywhere -> refused with stock's notice, no file.
   - a query with '/' is a VAULT-ROOT-relative path (folders are created),
     whatever newFileLocation says (r3/u02, r2/f02).
   - otherwise the folder comes from <vault>/.obsidian/app.json:
       newFileLocation absent | "root"   -> vault root          (r5, r4)
       "current"                          -> folder of the ACTIVE note (r3)
       "folder" + newFileFolderPath       -> that folder if it EXISTS,
                                             else the vault root, never mkdir'd (r2z, r2)
   app.json is READ only: stock left it byte-identical (unknown keys
   included) in every run, and so do we.
   Pure rules only (goal wasm-wsm): the desktop adapter (src-tauri/src/qscreate.rs
   resolve_in) probes folders on disk without following a symlink, the web backend
   probes OPFS; both call `resolve` here. */

pub const NOTICE_ILLEGAL: &str = "File name cannot contain any of the following characters: \\ / :";

#[derive(Debug, PartialEq, Eq)]
pub enum QsName {
    /// vault-relative note name, no `.md` (`Projects/Foo`)
    Create(String),
    /// refused, with the notice stock shows
    Refused(&'static str),
    /// nothing left to create after the '#' cut
    Empty,
}

/// the trimmed `newFileFolderPath` of `newFileLocation: "folder"` (None = another
/// mode, or no folder set): the ONE folder `resolve` will ask `dir_exists` about
pub fn folder_path(cfg: &serde_json::Value) -> Option<&str> {
    if cfg.get("newFileLocation").and_then(|v| v.as_str()) != Some("folder") {
        return None;
    }
    let f = cfg.get("newFileFolderPath").and_then(|v| v.as_str()).unwrap_or("").trim().trim_matches('/');
    (!f.is_empty()).then_some(f)
}

/// the stock rules over an already-parsed app.json and a folder probe.
pub fn resolve(cfg: &serde_json::Value, query: &str, active: Option<&str>, dir_exists: &dyn Fn(&str) -> bool) -> QsName {
    let q = query.split('#').next().unwrap_or("").trim();
    if q.is_empty() {
        return QsName::Empty;
    }
    if q.contains('\\') || q.contains(':') {
        return QsName::Refused(NOTICE_ILLEGAL);
    }
    if q.contains('/') {
        let parts: Vec<&str> = q.split('/').map(str::trim).collect();
        if parts.iter().any(|p| p.is_empty()) {
            return QsName::Refused(NOTICE_ILLEGAL);   // "a//b", "/a", "a/": no empty path segment
        }
        return QsName::Create(parts.join("/"));
    }
    let dir = match cfg.get("newFileLocation").and_then(|v| v.as_str()) {
        Some("current") => active
            .and_then(|a| a.rsplit_once('/').map(|(d, _)| d.to_string()))
            .unwrap_or_default(),
        Some("folder") => folder_path(cfg).filter(|f| dir_exists(f)).map(String::from).unwrap_or_default(),
        _ => String::new(),
    };
    QsName::Create(if dir.is_empty() { q.to_string() } else { format!("{dir}/{q}") })
}


#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// the folder `resolve` probes is exactly `folder_path` (the web backend stats only that one)
    #[test]
    fn folder_path_is_the_only_probe() {
        let cfg = json!({"newFileLocation":"folder","newFileFolderPath":" /deep/box/ "});
        assert_eq!(folder_path(&cfg), Some("deep/box"));
        assert_eq!(folder_path(&json!({"newFileLocation":"folder","newFileFolderPath":"/"})), None);
        assert_eq!(folder_path(&json!({"newFileLocation":"current","newFileFolderPath":"X"})), None);
        let asked = std::cell::RefCell::new(Vec::new());
        let probe = |f: &str| { asked.borrow_mut().push(f.to_string()); true };
        assert_eq!(resolve(&cfg, "N", None, &probe), QsName::Create("deep/box/N".into()));
        assert_eq!(*asked.borrow(), vec!["deep/box".to_string()]);
        assert_eq!(resolve(&cfg, "N", None, &|_| false), QsName::Create("N".into()));
    }
}
