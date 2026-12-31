// SPDX-License-Identifier: GPL-3.0-or-later
//! The comment folder: a vault-relative folder, `comments/` by default.
//!
//! The setting is a value from a vault config file, so it is checked every time
//! it is read. The lexical rules are the ones agent paths have
//! (`mcp_core::paths`): no `..`, no absolute path, no drive letter, no
//! backslash, not the config folder in any spelling. A symlink on the way is
//! refused by `vaultfs` at every access, which also covers one made later.

use opensidian_mcp_core::paths::{fold_name, PathError, VaultPath};
use std::path::{Path, PathBuf};

pub const DEFAULT: &str = "comments";
/// The vault config file with the setting: `{"folder": "comments"}`.
pub const CONFIG_REL: &str = ".obsidian/comments.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    path: VaultPath,
}

impl Default for Folder {
    fn default() -> Self {
        Folder { path: VaultPath::parse(DEFAULT).expect("the default folder is a valid path") }
    }
}

impl Folder {
    /// The setting of the vault at `root`. A missing, unreadable or not allowed
    /// value counts as not set, as with the other vault settings.
    pub fn load(root: &Path) -> Folder {
        setting(root).and_then(|s| Folder::parse(&s).ok()).unwrap_or_default()
    }

    /// The setting as typed. Surrounding spaces and a trailing `/` are dropped.
    pub fn parse(raw: &str) -> Result<Folder, String> {
        let path = VaultPath::parse(raw.trim()).map_err(|e| match e {
            // the vault root would turn every note into a possible comment
            PathError::Empty => "choose a folder inside the vault".to_string(),
            e => e.to_string(),
        })?;
        for c in path.components() {
            // hidden folders (.git, .trash) are not part of the vault's notes
            if fold_name(c).starts_with('.') {
                return Err("hidden folders cannot hold comments".into());
            }
            if c.contains([':', '*', '?', '"', '<', '>', '|']) || c.ends_with(['.', ' ']) || c.starts_with(' ') {
                return Err("the folder name has a character that is not allowed".into());
            }
        }
        Ok(Folder { path })
    }

    /// `/`-separated, no trailing slash.
    pub fn as_str(&self) -> String {
        self.path.as_string()
    }

    pub fn rel(&self) -> PathBuf {
        self.path.to_rel_path()
    }

    /// Vault-relative path of the file of `id`, `/`-separated.
    pub fn file(&self, id: &str) -> String {
        format!("{}/{}", self.path.as_string(), super::id::file_name(id))
    }

    /// The id when `rel` (`/`-separated) is a comment file of this folder,
    /// exactly as the app writes it. Sub-folders hold no comments.
    pub fn id_of<'a>(&self, rel: &'a str) -> Option<&'a str> {
        let (dir, name) = rel.rsplit_once('/')?;
        if dir != self.as_str() {
            return None;
        }
        super::id::from_file_name(name)
    }

    /// Could `rel` reach a comment file of this folder on some file system? The
    /// check the general tools are guarded with: it folds case, normalisation
    /// and invisible characters on every component.
    pub fn may_hold(&self, rel: &str) -> bool {
        let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        let Some((name, dirs)) = parts.split_last() else { return false };
        let own = self.path.components();
        let same = |a: &str, b: &str| fold_name(a).trim_end_matches(['.', ' ']) == fold_name(b).trim_end_matches(['.', ' ']);
        dirs.len() == own.len() && dirs.iter().zip(own).all(|(a, b)| same(a, b)) && super::id::names_comment(name)
    }
}

fn setting(root: &Path) -> Option<String> {
    let raw = crate::vaultfs::read_string(root, Path::new(CONFIG_REL), 1 << 20).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    Some(v.get("folder")?.as_str()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_folder_accepts_plain_vault_folders() {
        assert_eq!(Folder::default().as_str(), "comments");
        for (raw, want) in [("comments/", "comments"), (" meta/comments ", "meta/comments"), ("Notizen/Übersicht", "Notizen/Übersicht"), ("a//b/./c", "a/b/c")] {
            assert_eq!(Folder::parse(raw).unwrap().as_str(), want, "{raw}");
        }
    }

    #[test]
    fn comments_folder_refuses_ways_out_of_the_vault() {
        for bad in [
            "", " ", "/", ".", "..", "../x", "a/../../x", "a/..", "/etc", "~/x", "C:/x", "C:x", "a\\b", "\\\\srv\\x", "a\0b", "a\nb",
            ".obsidian", ".Obsidian/x", "a/.obsidian", ".git", ".trash/x", "a/.hidden", "\u{200b}.obsidian", ".\u{200b}./x", "a:b", "a.", "a ",
        ] {
            // a trailing space of the whole value is only trimmed
            if bad == "a " {
                assert_eq!(Folder::parse(bad).unwrap().as_str(), "a");
                continue;
            }
            assert!(Folder::parse(bad).is_err(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn comments_folder_knows_its_files() {
        let f = Folder::parse("meta/comments").unwrap();
        assert_eq!(f.file("c-k7m2qx9d"), "meta/comments/c-k7m2qx9d.md");
        assert_eq!(f.id_of("meta/comments/c-k7m2qx9d.md"), Some("c-k7m2qx9d"));
        for no in ["comments/c-k7m2qx9d.md", "meta/comments/sub/c-k7m2qx9d.md", "meta/comments/readme.md", "c-k7m2qx9d.md", "meta/comments2/c-k7m2qx9d.md"] {
            assert_eq!(f.id_of(no), None, "{no}");
            assert!(!f.may_hold(no), "{no}");
        }
        for yes in ["meta/comments/c-k7m2qx9d.md", "META/Comments/C-K7M2QX9D.md", "meta//./comments/c-k7m2qx9d.md", "meta/comments./c-k7m2qx9d.md"] {
            assert!(f.may_hold(yes), "{yes}");
        }
    }
}
