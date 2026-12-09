// SPDX-License-Identifier: GPL-3.0-or-later
/*! Issue #119 — Properties, desktop adapter. The pure half (types.json merge, the
   property census, propertiesInDocument mode, property search) moved to
   opensidian-core props (wasm goal item 5) and is re-exported here, so every
   `props::X` path in main.rs is unchanged. Only the fd-based file read stays. */

pub use opensidian_core::props::*;
use std::collections::BTreeMap;
use std::path::Path;

/// lowercase name -> assigned type (an unparsable file reads as no assignment)
pub fn types_in(root: &Path) -> BTreeMap<String, String> {
    // #250: vaultfs fd read (no symlink, regular file by fstat, capped on the fd)
    let cur = crate::vaultfs::read_string(root, Path::new(TYPES_REL), crate::vaultfs::CFG_MAX).unwrap_or_default();
    types_from_json(&cur)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_in_reads_lowercase() {
        let d = std::env::temp_dir().join(format!("props-types-{}", std::process::id()));
        std::fs::create_dir_all(d.join(".obsidian")).unwrap();
        std::fs::write(d.join(TYPES_REL), "{\"types\":{\"Due\":\"date\",\"n\":7}}").unwrap();
        let t = types_in(&d);
        assert_eq!(t.get("due").map(String::as_str), Some("date"));
        assert!(t.get("n").is_none(), "a non-string type is not an assignment");
        std::fs::write(d.join(TYPES_REL), "garbage").unwrap();
        assert!(types_in(&d).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
