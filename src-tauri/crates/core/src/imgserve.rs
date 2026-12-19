// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* imgserve — the lexical half of serving a vault image (desktop main.rs R29.5 steps 1-3 +
   serve_image's Content-Type), shared by the desktop opensidian-img: handler (pct_decode,
   IMG_TYPES) and the web build, where an OPFS file has no URL and the shim turns these bytes
   into a blob: URL (goal wasm-gaps: a pasted image must render on web).
     DECODE  strict percent-decoding BEFORE any check (`%2e%2e%2f` is a plain `../` below);
             a `%` without two hex digits refuses the whole target
     NUL     refused
     REL     pasteimg::safe_rel: no `..`, no absolute path, no hidden component
     TYPE    extension allowlist IMG_TYPES (lowercased); the MIME comes from OUR table,
             never from the file
     CAP     drop::MAX_IMG_BYTES, on stat AND on the bytes read */
use crate::drop::MAX_IMG_BYTES;
use crate::pasteimg::safe_rel;
use crate::vault::Vault;

/// desktop main.rs IMG_TYPES (the desktop aliases this const): served extension -> Content-Type.
/// Same set as links::IMG_EXTS / drop::IMG_EXTS (a test pins them together).
pub const IMG_TYPES: [(&str, &str); 6] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("svg", "image/svg+xml"),
];

/// percent-decode a markdown image target (R29.3: `my%20pic.png` -> `my pic.png`).
/// Strict: a `%` not followed by two hex digits is not a valid escape and the
/// whole target is refused rather than half-decoded.
pub fn pct_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hi = (*b.get(i + 1)? as char).to_digit(16)?;
            let lo = (*b.get(i + 2)? as char).to_digit(16)?;
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// the served Content-Type for a vault path's extension, or None (not an image we serve)
pub fn mime_of(rel: &str) -> Option<&'static str> {
    let name = rel.rsplit('/').next()?;
    let (_, ext) = name.rsplit_once('.')?;
    let ext = ext.to_ascii_lowercase();
    IMG_TYPES.iter().find(|(e, _)| *e == ext).map(|(_, m)| *m)
}

/// steps 1-3: a (percent-encoded) image target -> (vault-relative path, Content-Type), or None
pub fn image_rel(target: &str) -> Option<(String, &'static str)> {
    let dec = pct_decode(target)?;
    if dec.contains('\0') {
        return None;
    }
    let rel = safe_rel(&dec)?;
    let mime = mime_of(&rel)?;
    Some((rel, mime))
}

/// the bytes of a contained vault image + its Content-Type, or None (serve nothing, say
/// nothing: a refused, missing, oversized or non-file target all read the same)
pub async fn image_bytes_v(v: &dyn Vault, target: &str) -> Option<(&'static str, Vec<u8>)> {
    let (rel, mime) = image_rel(target)?;
    let m = v.stat(&rel).await.ok()??;
    if m.is_dir || m.size > MAX_IMG_BYTES {
        return None;
    }
    let b = v.read(&rel).await.ok()?;
    (b.len() as u64 <= MAX_IMG_BYTES).then_some((mime, b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{block_ready, MemVault};

    #[test]
    fn decode_is_strict_and_happens_first() {
        assert_eq!(pct_decode("my%20pic.png").as_deref(), Some("my pic.png"));
        assert_eq!(pct_decode("a%2"), None);
        assert_eq!(pct_decode("a%zz.png"), None);
        assert_eq!(image_rel("%2e%2e%2fsecret.png"), None, "decoded before the containment check");
        assert_eq!(image_rel("a%00b.png"), None);
    }

    #[test]
    fn containment_and_type_allowlist() {
        assert_eq!(image_rel("assets/Pasted%20image%2020261219075506.png"), Some(("assets/Pasted image 20261219075506.png".into(), "image/png")));
        assert_eq!(image_rel("A/B.JPG"), Some(("A/B.JPG".into(), "image/jpeg")));
        assert_eq!(image_rel("x.svg").map(|r| r.1), Some("image/svg+xml"));
        for bad in ["../x.png", "/etc/x.png", ".obsidian/x.png", "a/.h/x.png", "./x.png", "x.html", "x.png.js", "x", "dir/"] {
            assert_eq!(image_rel(bad), None, "{bad}");
        }
    }

    #[test]
    fn same_set_as_the_index_and_drop() {
        let ours: Vec<&str> = IMG_TYPES.iter().map(|(e, _)| *e).collect();
        assert_eq!(ours, crate::links::IMG_EXTS.to_vec());
        assert_eq!(ours, crate::drop::IMG_EXTS.to_vec());
    }

    #[test]
    fn bytes_over_the_vault() {
        let v = MemVault::new();
        block_ready(v.write("assets/p q.png", b"\x89PNGxx")).unwrap();
        block_ready(v.write("n.md", b"# n")).unwrap();
        assert_eq!(block_ready(image_bytes_v(&v, "assets/p%20q.png")), Some(("image/png", b"\x89PNGxx".to_vec())));
        assert_eq!(block_ready(image_bytes_v(&v, "assets/p q.png")).map(|r| r.0), Some("image/png"));
        assert_eq!(block_ready(image_bytes_v(&v, "n.md")), None);
        assert_eq!(block_ready(image_bytes_v(&v, "missing.png")), None);
        assert_eq!(block_ready(image_bytes_v(&v, "assets")), None);
    }
}
