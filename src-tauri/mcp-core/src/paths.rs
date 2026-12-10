// SPDX-License-Identifier: GPL-3.0-or-later
//! Vault-relative path validation (design §12.2, §13.1 "Paths").
//!
//! Every path an agent sends is a *vault-relative* string. It is checked
//! here twice:
//!
//! 1. lexically ([`VaultPath::parse`]): no empty path, no NUL or control
//!    characters, no absolute path, no drive letter, no backslash, no `..`
//!    and no component that is the vault config folder `.obsidian` in any
//!    case, Unicode normalisation (NFC/NFD/NFKC) or zero-width spelling;
//! 2. against the real file system ([`resolve`]): walked component by
//!    component from the canonical vault root with `symlink_metadata`, so a
//!    symlink anywhere on the way is refused, and the final path is compared
//!    to the root by canonical *components* (never by string prefix, which
//!    is the CVE-2025-53109/53110 bug class: `/vault-old` is not inside
//!    `/vault`).

use std::fmt;
use std::path::{Component, Path, PathBuf};

/// The vault configuration folder. Refused by every tool.
pub const CONFIG_DIR: &str = ".obsidian";

/// Maximum accepted length of a vault-relative path, in bytes.
pub const MAX_PATH_BYTES: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    Empty,
    TooLong,
    Nul,
    ControlChar,
    Absolute,
    Backslash,
    ParentDir,
    ConfigDir,
    Symlink(String),
    OutsideVault,
    NotFound(String),
    Io(String),
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathError::Empty => write!(f, "path is empty"),
            PathError::TooLong => write!(f, "path is longer than {MAX_PATH_BYTES} bytes"),
            PathError::Nul => write!(f, "path contains a NUL character"),
            PathError::ControlChar => write!(f, "path contains a control character"),
            PathError::Absolute => write!(f, "path must be relative to the vault root"),
            PathError::Backslash => write!(f, "path must use '/' as separator"),
            PathError::ParentDir => write!(f, "path must not contain '..'"),
            PathError::ConfigDir => write!(f, "the vault config folder is not accessible"),
            PathError::Symlink(p) => write!(f, "symbolic links are refused: {p}"),
            PathError::OutsideVault => write!(f, "path is outside the vault"),
            PathError::NotFound(p) => write!(f, "not found: {p}"),
            PathError::Io(e) => write!(f, "i/o error: {e}"),
        }
    }
}

impl std::error::Error for PathError {}

/// A lexically valid vault-relative path: non-empty components joined by
/// `/`, `.` components and repeated slashes removed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VaultPath {
    parts: Vec<String>,
}

impl VaultPath {
    /// Validate an agent-supplied path. See the module docs for the rules.
    pub fn parse(raw: &str) -> Result<VaultPath, PathError> {
        if raw.is_empty() {
            return Err(PathError::Empty);
        }
        if raw.len() > MAX_PATH_BYTES {
            return Err(PathError::TooLong);
        }
        if raw.contains('\0') {
            return Err(PathError::Nul);
        }
        if raw.chars().any(|c| c.is_control()) {
            return Err(PathError::ControlChar);
        }
        if raw.contains('\\') {
            return Err(PathError::Backslash);
        }
        if raw.starts_with('/') || raw.starts_with('~') || has_drive_prefix(raw) {
            return Err(PathError::Absolute);
        }
        let mut parts = Vec::new();
        for comp in raw.split('/') {
            match comp {
                "" | "." => continue,
                ".." => return Err(PathError::ParentDir),
                c => {
                    // a name made of dots and invisible characters could be
                    // read as `..` by something downstream
                    if !c.is_empty() && fold_name(c).chars().all(|ch| ch == '.') {
                        return Err(PathError::ParentDir);
                    }
                    if is_config_dir_name(c) {
                        return Err(PathError::ConfigDir);
                    }
                    parts.push(c.to_string());
                }
            }
        }
        if parts.is_empty() {
            return Err(PathError::Empty);
        }
        Ok(VaultPath { parts })
    }

    /// Same rules as [`parse`](Self::parse) but the empty string / `.`
    /// mean the vault root (for `vault_list(path?)`).
    pub fn parse_dir(raw: &str) -> Result<VaultPath, PathError> {
        if raw.trim_matches('/').is_empty() || raw == "." {
            return Ok(VaultPath { parts: Vec::new() });
        }
        VaultPath::parse(raw)
    }

    pub fn root() -> VaultPath {
        VaultPath { parts: Vec::new() }
    }

    pub fn is_root(&self) -> bool {
        self.parts.is_empty()
    }

    pub fn components(&self) -> &[String] {
        &self.parts
    }

    pub fn as_string(&self) -> String {
        self.parts.join("/")
    }

    pub fn file_name(&self) -> Option<&str> {
        self.parts.last().map(|s| s.as_str())
    }

    /// File name without its last extension.
    pub fn stem(&self) -> Option<&str> {
        self.file_name().map(|n| match n.rfind('.') {
            Some(i) if i > 0 => &n[..i],
            _ => n,
        })
    }

    pub fn extension(&self) -> Option<&str> {
        self.file_name().and_then(|n| match n.rfind('.') {
            Some(i) if i > 0 => Some(&n[i + 1..]),
            _ => None,
        })
    }

    pub fn parent(&self) -> VaultPath {
        let mut parts = self.parts.clone();
        parts.pop();
        VaultPath { parts }
    }

    /// Component-wise prefix test (`a/b` is under `a`, `ab/c` is not).
    pub fn starts_with(&self, other: &VaultPath) -> bool {
        other.parts.len() <= self.parts.len()
            && self.parts.iter().zip(&other.parts).all(|(a, b)| a == b)
    }

    pub fn join(&self, name: &str) -> Result<VaultPath, PathError> {
        let mut s = self.as_string();
        if !s.is_empty() {
            s.push('/');
        }
        s.push_str(name);
        VaultPath::parse(&s)
    }

    /// Relative std path (for joining onto a vault root).
    pub fn to_rel_path(&self) -> PathBuf {
        self.parts.iter().collect()
    }
}

impl fmt::Display for VaultPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_string())
    }
}

fn has_drive_prefix(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// Characters a file system or a renderer may ignore when comparing names
/// (zero-width and format characters, variation selectors, soft hyphen).
fn is_ignorable(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x034F | 0x061C | 0x115F | 0x1160 | 0x17B4 | 0x17B5
        | 0x180B..=0x180F | 0x200B..=0x200F | 0x202A..=0x202E
        | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0
        | 0x1BCA0..=0x1BCA3 | 0xE0000..=0xE0FFF)
}

/// Combining marks (the blocks that matter for Latin text after NFKD).
fn is_combining(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF
        | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// A loose "skeleton" of a file name: NFKD, combining marks and ignorable
/// characters dropped, lower-cased (with the dotless/dotted i folded).
/// Two names with the same skeleton may be the same folder on a
/// case-insensitive or normalising file system (macOS), or look the same
/// to a user, so the config-folder check compares skeletons.
pub fn fold_name(name: &str) -> String {
    let nfkd = icu_normalizer::DecomposingNormalizerBorrowed::new_nfkd().normalize(name);
    let mut out = String::with_capacity(nfkd.len());
    for c in nfkd.chars() {
        if is_ignorable(c) || is_combining(c) {
            continue;
        }
        match c {
            'ı' | 'İ' => out.push('i'),
            _ => out.extend(c.to_lowercase()),
        }
    }
    out
}

/// True when `name` is the vault config folder in any spelling.
pub fn is_config_dir_name(name: &str) -> bool {
    // fast path first, then the folded comparison
    name.eq_ignore_ascii_case(CONFIG_DIR) || fold_name(name) == CONFIG_DIR
}

/// Component-wise containment: is `candidate` equal to or below `root`?
/// Both should be canonical. Never a string prefix test.
pub fn is_within(root: &Path, candidate: &Path) -> bool {
    let r: Vec<Component> = root.components().collect();
    let c: Vec<Component> = candidate.components().collect();
    if r.iter().chain(c.iter()).any(|x| matches!(x, Component::ParentDir)) {
        return false;
    }
    c.len() >= r.len() && r.iter().zip(&c).all(|(a, b)| a == b)
}

/// Turn an absolute path (e.g. from `opensidian claim <path>`) into a
/// vault path, if and only if it is inside the canonical vault root.
pub fn to_vault_path(root: &Path, abs: &Path) -> Result<VaultPath, PathError> {
    let root = root.canonicalize().map_err(|e| PathError::Io(e.to_string()))?;
    if !abs.is_absolute() {
        return Err(PathError::OutsideVault);
    }
    // canonicalize the parent only: the file itself may be a symlink, which
    // `resolve` must see and refuse, not silently follow
    let parent = abs.parent().ok_or(PathError::OutsideVault)?;
    let name = abs.file_name().ok_or(PathError::OutsideVault)?;
    let parent = parent.canonicalize().map_err(|e| PathError::Io(e.to_string()))?;
    let full = parent.join(name);
    if !is_within(&root, &full) {
        return Err(PathError::OutsideVault);
    }
    let rel = full.strip_prefix(&root).map_err(|_| PathError::OutsideVault)?;
    let s = rel.to_str().ok_or(PathError::OutsideVault)?;
    VaultPath::parse(s)
}

/// Resolve a vault path against the real vault root.
///
/// Walks from the canonical root one component at a time with
/// `symlink_metadata` and refuses any symlink. With `must_exist == false`
/// the final component (and only the final component) may be missing, so
/// a create can be checked before it happens; its parent must exist.
pub fn resolve(root: &Path, vp: &VaultPath, must_exist: bool) -> Result<PathBuf, PathError> {
    let root = root.canonicalize().map_err(|e| PathError::Io(e.to_string()))?;
    let mut cur = root.clone();
    let n = vp.parts.len();
    for (i, part) in vp.parts.iter().enumerate() {
        cur.push(part);
        match std::fs::symlink_metadata(&cur) {
            Ok(md) => {
                if md.file_type().is_symlink() {
                    return Err(PathError::Symlink(vp.parts[..=i].join("/")));
                }
                if i + 1 < n && !md.is_dir() {
                    return Err(PathError::NotFound(vp.parts[..=i].join("/")));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if must_exist || i + 1 < n {
                    return Err(PathError::NotFound(vp.parts[..=i].join("/")));
                }
            }
            Err(e) => return Err(PathError::Io(e.to_string())),
        }
    }
    // belt and braces: the walked path must still be inside the canonical
    // root by components (a race could swap a dir for a link after the walk;
    // the app's vaultfs opens with O_NOFOLLOW for the actual I/O)
    if cur.exists() {
        let canon = cur.canonicalize().map_err(|e| PathError::Io(e.to_string()))?;
        if !is_within(&root, &canon) {
            return Err(PathError::OutsideVault);
        }
        // a case-insensitive file system could map a harmless-looking name
        // onto the config folder: check the names that are really on disk
        if let Ok(rel) = canon.strip_prefix(&root) {
            for c in rel.components() {
                if let Component::Normal(os) = c {
                    if is_config_dir_name(&os.to_string_lossy()) {
                        return Err(PathError::ConfigDir);
                    }
                }
            }
        }
    }
    Ok(cur)
}

#[cfg(test)]
pub(crate) mod testdir {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static N: AtomicU64 = AtomicU64::new(0);

    /// A fresh, unique directory under the system temp dir, removed on drop.
    pub struct TestDir(pub PathBuf);

    impl TestDir {
        pub fn new(tag: &str) -> TestDir {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let p = std::env::temp_dir().join(format!(
                "osmcp-{tag}-{}-{}-{nanos}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&p).unwrap();
            TestDir(p.canonicalize().unwrap())
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testdir::TestDir;
    use super::*;
    use std::fs;

    fn p(s: &str) -> Result<VaultPath, PathError> {
        VaultPath::parse(s)
    }

    #[test]
    fn plain_paths_parse_and_normalise() {
        assert_eq!(p("a/b.md").unwrap().as_string(), "a/b.md");
        assert_eq!(p("a//./b.md").unwrap().as_string(), "a/b.md");
        assert_eq!(p("Notes/Ünïcödé 日本.md").unwrap().components().len(), 2);
        assert_eq!(p("a/b.md").unwrap().stem(), Some("b"));
        assert_eq!(p("a/.hidden").unwrap().stem(), Some(".hidden"));
        assert_eq!(p("x.canvas").unwrap().extension(), Some("canvas"));
    }

    #[test]
    fn empty_and_dot_only_refused() {
        assert_eq!(p(""), Err(PathError::Empty));
        assert_eq!(p("."), Err(PathError::Empty));
        assert_eq!(p("./"), Err(PathError::Empty));
        assert!(VaultPath::parse_dir("").unwrap().is_root());
        assert!(VaultPath::parse_dir("/").unwrap().is_root());
    }

    #[test]
    fn parent_dir_refused_everywhere() {
        assert_eq!(p(".."), Err(PathError::ParentDir));
        assert_eq!(p("../x.md"), Err(PathError::ParentDir));
        assert_eq!(p("a/../../x.md"), Err(PathError::ParentDir));
        assert_eq!(p("a/.."), Err(PathError::ParentDir));
        // dots hidden behind zero-width characters
        assert_eq!(p("a/.\u{200B}./x"), Err(PathError::ParentDir));
        assert_eq!(p("a/..."), Err(PathError::ParentDir));
    }

    #[test]
    fn absolute_paths_refused() {
        assert_eq!(p("/etc/passwd"), Err(PathError::Absolute));
        assert_eq!(p("C:/x"), Err(PathError::Absolute));
        assert_eq!(p("~/x"), Err(PathError::Absolute));
        assert_eq!(p("a\\b"), Err(PathError::Backslash));
        assert_eq!(p("\\\\server\\share"), Err(PathError::Backslash));
    }

    #[test]
    fn nul_and_control_refused() {
        assert_eq!(p("a\0b.md"), Err(PathError::Nul));
        assert_eq!(p("a\nb.md"), Err(PathError::ControlChar));
        assert_eq!(p("a\u{7f}b"), Err(PathError::ControlChar));
        assert_eq!(p(&"a".repeat(MAX_PATH_BYTES + 1)), Err(PathError::TooLong));
    }

    #[test]
    fn config_dir_refused_plain_and_nested() {
        assert_eq!(p(".obsidian"), Err(PathError::ConfigDir));
        assert_eq!(p(".obsidian/app.json"), Err(PathError::ConfigDir));
        assert_eq!(p("sub/.obsidian/plugins/x/main.js"), Err(PathError::ConfigDir));
        assert!(p(".obsidian-notes/x.md").is_ok());
        assert!(p("obsidian/x.md").is_ok());
    }

    #[test]
    fn config_dir_refused_in_case_variants() {
        assert_eq!(p(".Obsidian/app.json"), Err(PathError::ConfigDir));
        assert_eq!(p(".OBSIDIAN"), Err(PathError::ConfigDir));
        assert_eq!(p(".oBsIdIaN/x"), Err(PathError::ConfigDir));
        // Turkish dotless / dotted capital i
        assert_eq!(p(".obsıdıan/x"), Err(PathError::ConfigDir));
        assert_eq!(p(".OBSİDİAN/x"), Err(PathError::ConfigDir));
        // Kelvin-style compatibility letters: fullwidth
        assert_eq!(p("．ｏｂｓｉｄｉａｎ/x"), Err(PathError::ConfigDir));
    }

    #[test]
    fn config_dir_refused_in_nfc_and_nfd_variants() {
        // NFC: precomposed ì (U+00EC); NFD: i + combining grave (U+0300).
        let nfc = ".obs\u{00EC}dian/app.json";
        let nfd = ".obsi\u{0300}dian/app.json";
        assert_ne!(nfc, nfd);
        assert_eq!(p(nfc), Err(PathError::ConfigDir));
        assert_eq!(p(nfd), Err(PathError::ConfigDir));
        // NFD with a case change on top
        assert_eq!(p(".OBSI\u{0301}DIAN"), Err(PathError::ConfigDir));
        // zero-width joiners / BOM inside the name
        assert_eq!(p(".obs\u{200D}idian"), Err(PathError::ConfigDir));
        assert_eq!(p("\u{FEFF}.obsidian"), Err(PathError::ConfigDir));
    }

    #[test]
    fn fold_name_is_stable_on_plain_names() {
        assert_eq!(fold_name("Notes"), "notes");
        assert_eq!(fold_name("Cafe\u{0301}"), "cafe");
        assert_eq!(fold_name("Café"), "cafe");
    }

    #[test]
    fn vault_path_starts_with_is_component_wise() {
        let a = p("vault/x.md").unwrap();
        assert!(a.starts_with(&p("vault").unwrap()));
        assert!(!p("vault-old/x.md").unwrap().starts_with(&p("vault").unwrap()));
        assert!(a.starts_with(&VaultPath::root()));
    }

    #[test]
    fn is_within_vault_vs_vault_old_prefix_regression() {
        // CVE-2025-53109/53110: a string-prefix check accepts /vault-old.
        let root = Path::new("/home/u/vault");
        assert!(is_within(root, Path::new("/home/u/vault")));
        assert!(is_within(root, Path::new("/home/u/vault/a/b.md")));
        assert!(!is_within(root, Path::new("/home/u/vault-old")));
        assert!(!is_within(root, Path::new("/home/u/vault-old/secret.md")));
        assert!(!is_within(root, Path::new("/home/u/vaultx/a.md")));
        assert!(!is_within(root, Path::new("/home/u")));
        assert!(!is_within(root, Path::new("/home/u/vault/../vault-old/a")));
    }

    #[test]
    fn resolve_vault_vs_vault_old_on_disk() {
        let t = TestDir::new("prefix");
        let vault = t.0.join("vault");
        let old = t.0.join("vault-old");
        fs::create_dir_all(&vault).unwrap();
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("secret.md"), "s").unwrap();
        fs::write(vault.join("ok.md"), "o").unwrap();
        assert!(resolve(&vault, &p("ok.md").unwrap(), true).is_ok());
        // the absolute sibling path is not convertible into the vault
        assert_eq!(
            to_vault_path(&vault, &old.join("secret.md")),
            Err(PathError::OutsideVault)
        );
        assert_eq!(
            to_vault_path(&vault, &vault.join("ok.md")).unwrap().as_string(),
            "ok.md"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_refused() {
        let t = TestDir::new("symlink");
        let vault = t.0.join("vault");
        let outside = t.0.join("outside");
        fs::create_dir_all(&vault).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.md"), "secret").unwrap();
        std::os::unix::fs::symlink(&outside, vault.join("link")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.md"), vault.join("s.md")).unwrap();
        let r = resolve(&vault, &p("link/secret.md").unwrap(), true);
        assert!(matches!(r, Err(PathError::Symlink(ref s)) if s == "link"), "{r:?}");
        let r = resolve(&vault, &p("s.md").unwrap(), true);
        assert!(matches!(r, Err(PathError::Symlink(_))), "{r:?}");
        // creating a new file through the linked dir is refused too
        let r = resolve(&vault, &p("link/new.md").unwrap(), false);
        assert!(matches!(r, Err(PathError::Symlink(_))), "{r:?}");
        // and an absolute path through the link is not a vault path
        assert!(to_vault_path(&vault, &vault.join("link").join("secret.md")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_inside_vault_also_refused() {
        // even a link that stays inside the vault is refused: links are
        // how config-folder aliases are made
        let t = TestDir::new("innerlink");
        fs::create_dir_all(t.0.join(".obsidian")).unwrap();
        fs::write(t.0.join(".obsidian/app.json"), "{}").unwrap();
        std::os::unix::fs::symlink(t.0.join(".obsidian"), t.0.join("cfg")).unwrap();
        let r = resolve(&t.0, &p("cfg/app.json").unwrap(), true);
        assert!(matches!(r, Err(PathError::Symlink(_))), "{r:?}");
    }

    #[test]
    fn resolve_missing_and_create_rules() {
        let t = TestDir::new("missing");
        fs::create_dir_all(t.0.join("dir")).unwrap();
        fs::write(t.0.join("file.md"), "x").unwrap();
        assert!(matches!(
            resolve(&t.0, &p("nope.md").unwrap(), true),
            Err(PathError::NotFound(_))
        ));
        assert_eq!(
            resolve(&t.0, &p("dir/new.md").unwrap(), false).unwrap(),
            t.0.join("dir/new.md")
        );
        // parent must exist for a create
        assert!(matches!(
            resolve(&t.0, &p("nodir/new.md").unwrap(), false),
            Err(PathError::NotFound(_))
        ));
        // a file used as a directory
        assert!(matches!(
            resolve(&t.0, &p("file.md/x").unwrap(), false),
            Err(PathError::NotFound(_))
        ));
    }

    #[test]
    fn join_and_parent() {
        let d = p("a/b").unwrap();
        assert_eq!(d.join("c.md").unwrap().as_string(), "a/b/c.md");
        assert_eq!(d.join("../c.md"), Err(PathError::ParentDir));
        assert_eq!(d.join(".OBSIDIAN"), Err(PathError::ConfigDir));
        assert_eq!(d.parent().as_string(), "a");
        assert_eq!(VaultPath::root().join("x.md").unwrap().as_string(), "x.md");
    }
}
