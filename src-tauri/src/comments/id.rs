// SPDX-License-Identifier: GPL-3.0-or-later
//! Comment ids: `c-` + 8 characters of lowercase Crockford base32 (no i, l, o,
//! u), 40 random bits. The id is the file name without `.md` and never changes.

use std::io;

const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
/// Characters after `c-`.
const LEN: usize = 8;

/// A new id from `random` (the app passes `vaultfs::os_random`).
pub fn generate(random: &mut dyn FnMut(&mut [u8]) -> io::Result<()>) -> io::Result<String> {
    let mut b = [0u8; 5];
    random(&mut b)?;
    let bits = b.iter().fold(0u64, |n, x| (n << 8) | u64::from(*x));
    let mut s = String::with_capacity(LEN + 2);
    s.push_str("c-");
    for i in (0..LEN).rev() {
        s.push(char::from(ALPHABET[((bits >> (5 * i)) & 31) as usize]));
    }
    Ok(s)
}

/// Is `s` exactly an id as the app writes it?
pub fn is_id(s: &str) -> bool {
    s.strip_prefix("c-").is_some_and(|r| r.len() == LEN && r.bytes().all(|b| ALPHABET.contains(&b)))
}

/// The id in a file name (`c-k7m2qx9d.md`).
pub fn from_file_name(name: &str) -> Option<&str> {
    name.strip_suffix(".md").filter(|s| is_id(s))
}

/// The file name of `id`.
pub fn file_name(id: &str) -> String {
    format!("{id}.md")
}

/// Could `name` be the file name of a comment on a file system that ignores
/// case, Unicode normalisation or invisible characters? The guards use this
/// one: they must refuse every spelling that can reach a comment file.
pub fn names_comment(name: &str) -> bool {
    let f = opensidian_mcp_core::paths::fold_name(name);
    // Windows drops trailing dots and spaces of a name
    from_file_name(f.trim_end_matches(['.', ' '])).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_id_shape_and_alphabet() {
        let fill = |v: u8| generate(&mut |b: &mut [u8]| { b.fill(v); Ok(()) }).unwrap();
        assert_eq!(fill(0), "c-00000000");
        assert_eq!(fill(0xff), "c-zzzzzzzz");
        // 0x08421 08421 = every 5-bit group is 1
        let one = generate(&mut |b: &mut [u8]| { b.copy_from_slice(&[0x08, 0x42, 0x10, 0x84, 0x21]); Ok(()) }).unwrap();
        assert_eq!(one, "c-11111111");
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..500 {
            let id = generate(&mut crate::vaultfs::os_random).unwrap();
            assert!(is_id(&id), "{id}");
            seen.insert(id);
        }
        assert_eq!(seen.len(), 500, "ids from the OS random source repeat");
    }

    #[test]
    fn comments_id_random_source_failure_is_an_error() {
        let r = generate(&mut |_: &mut [u8]| Err(io::Error::other("no entropy")));
        assert!(r.is_err());
    }

    #[test]
    fn comments_id_recognised_only_as_written() {
        assert_eq!(from_file_name("c-k7m2qx9d.md"), Some("c-k7m2qx9d"));
        for bad in ["c-k7m2qx9.md", "c-k7m2qx9dd.md", "c-K7M2QX9D.md", "c-k7m2qxio.md", "c-k7m2qx9d", "k7m2qx9d.md", "c-k7m2qx9d.md.md", "c-é7m2qx9.md"] {
            assert_eq!(from_file_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn comments_id_guard_sees_other_spellings() {
        for s in ["c-k7m2qx9d.md", "C-K7M2QX9D.MD", "c-k7m2\u{200b}qx9d.md", "c-k7m2qx9d.md.", "c-k7m2qx9d.md  ", "ｃ-k7m2qx9d.md"] {
            assert!(names_comment(s), "{s:?}");
        }
        for s in ["c-meetings.md", "notes.md", "c-k7m2qx9d.canvas"] {
            assert!(!names_comment(s), "{s:?}");
        }
    }
}
