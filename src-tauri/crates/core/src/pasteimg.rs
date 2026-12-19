// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* pasteimg — gh-paste (GitHub #19) rules, the platform-neutral half of the desktop's
   src-tauri pasteimg.rs (goal wasm-gaps). Stock 1.13.7 (harness docs/gh-paste/README.md):
   Ctrl+V of a PNG writes the bytes, unchanged, as `Pasted image <YYYYMMDDHHmmss>.png` (local
   time) in the attachment folder (`attachmentFolderPath`: "" or "/" = vault root, "att/sub" =
   that vault folder, "./" = the note's folder, "./img" = a folder under the note's folder) and
   inserts `![[Pasted image ….png]]` (`![](Pasted%20image%20….png)` with useMarkdownLinks). Two
   pastes in the same second: ` 1`, ` 2` ... PNG only.
   What lives here, used by the desktop (which keeps its O_NOFOLLOW / O_EXCL file creation) and
   by the web backend (paste_v over the core Vault trait, OPFS):
     TYPE   the MIME must be one we paste AND the bytes must carry its magic
     CAP    MAX_PASTE_BYTES, on the base64 length BEFORE decoding (b64_cap) and on the bytes
     STAMP  exactly 14 digits (it becomes part of a file name)
     DEST   rel_dir: no `..`, no hidden component, no absolute path beyond the stock "/"
     NO OVER  drop::cand_names: a taken name is skipped to the next ` <n>`, never written over
     LINK   link_text: wikilink or encodeURI markdown link, the full path when the basename is
            taken elsewhere (stock's "shortest") */
use serde_json::Value;

use crate::datefmt::Tm;
use crate::drop::{cand_names, MAX_IMG_BYTES};
use crate::vault::Vault;

/// the paste cap: the same 32 MB the image server and drops use
pub const MAX_PASTE_BYTES: u64 = MAX_IMG_BYTES;

/// clipboard MIME -> (extension, magic). Stock pastes PNG only.
pub const PASTE_TYPES: [(&str, &str, &[u8]); 1] = [("image/png", "png", b"\x89PNG\r\n\x1a\n")];

#[derive(Debug, PartialEq, serde::Serialize)]
pub struct Pasted {
    /// the embed to insert at the cursor
    pub text: String,
    /// the vault-relative path that was written
    pub path: String,
}

#[derive(Debug, PartialEq)]
pub enum PasteErr {
    NoNote,
    NotImage(String),
    BadMagic,
    Empty,
    TooBig(u64),
    BadStamp,
    BadAttachDir,
    NoFreeName,
    Io(String),
}

impl PasteErr {
    pub fn say(&self) -> String {
        match self {
            PasteErr::NoNote => "open a note first".into(),
            PasteErr::NotImage(m) => format!("{m}: not an image type Opensidian pastes"),
            PasteErr::BadMagic => "the clipboard image is not a PNG (its content does not match its type)".into(),
            PasteErr::Empty => "the clipboard image is empty".into(),
            PasteErr::TooBig(n) => format!("the clipboard image ({} MB) is over the {} MB limit", n / 1048576, MAX_PASTE_BYTES / 1048576),
            PasteErr::BadStamp => "invalid clock".into(),
            PasteErr::BadAttachDir => "the attachment folder is not inside the vault".into(),
            PasteErr::NoFreeName => "no free file name left in the attachment folder".into(),
            PasteErr::Io(e) => format!("the pasted image could not be saved ({e})"),
        }
    }
}

/// CAP on the base64 text BEFORE it is decoded (the desktop command's first check)
pub fn b64_cap(b64_len: usize) -> Result<(), PasteErr> {
    if b64_len as u64 > MAX_PASTE_BYTES / 3 * 4 + 8 {
        return Err(PasteErr::TooBig(b64_len as u64 / 4 * 3));
    }
    Ok(())
}

/// the local wall clock as `YYYYMMDDHHmmss`. The Tm crosses the IPC, so every field is
/// range-checked: the stamp becomes part of a file name and must be exactly 14 digits.
pub fn stamp(t: &Tm) -> Result<String, PasteErr> {
    let ok = (0..=9999).contains(&t.y) && (1..=12).contains(&t.mo) && (1..=31).contains(&t.d) && t.h < 24 && t.mi < 60 && t.s < 60;
    if !ok {
        return Err(PasteErr::BadStamp);
    }
    Ok(format!("{:04}{:02}{:02}{:02}{:02}{:02}", t.y, t.mo, t.d, t.h, t.mi, t.s))
}

/// TYPE + CAP + magic + STAMP, in the desktop's order: the extension to write
pub fn check(mime: &str, bytes: &[u8], stamp: &str) -> Result<&'static str, PasteErr> {
    let Some((_, ext, magic)) = PASTE_TYPES.iter().find(|(m, _, _)| *m == mime) else {
        return Err(PasteErr::NotImage(mime.chars().filter(|c| !c.is_control()).take(64).collect()));
    };
    if bytes.is_empty() {
        return Err(PasteErr::Empty);
    }
    if bytes.len() as u64 > MAX_PASTE_BYTES {
        return Err(PasteErr::TooBig(bytes.len() as u64));
    }
    if !bytes.starts_with(magic) {
        return Err(PasteErr::BadMagic);
    }
    if stamp.len() != 14 || !stamp.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PasteErr::BadStamp);
    }
    Ok(*ext)
}

/// the attachment name parts (`base` and `ext` carry no `/`; ext alphanumeric)
pub fn name_ok(base: &str, ext: &str) -> bool {
    !(base.is_empty() || base.contains(['/', '\0']) || ext.is_empty() || !ext.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// desktop safe_rel over '/'-separated text (std Path semantics on unix): every component a
/// normal name that is not hidden; a leading "/" or "." component, or "..", refuses; empty
/// components and interior "." are skipped; nothing left = None.
pub fn safe_rel(name: &str) -> Option<String> {
    if name.starts_with('/') {
        return None;
    }
    let mut out: Vec<&str> = Vec::new();
    for (i, c) in name.split('/').enumerate() {
        match c {
            "" => {}
            "." if i == 0 => return None,
            "." => {}
            c if c.starts_with('.') => return None,
            c => out.push(c),
        }
    }
    (!out.is_empty()).then(|| out.join("/"))
}

/// the parent folder of a vault path ("" at the root)
fn parent_of(rel: &str) -> &str {
    rel.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}

/// attachmentFolderPath -> the vault-relative folder ("" = the vault root) for a note at
/// `note_rel` (`sub/N.md`). None = a value we refuse (traversal, hidden, absolute beyond "/").
pub fn rel_dir(cfg: &str, note_rel: &str) -> Option<String> {
    let w = cfg.trim();
    if w.is_empty() || w == "/" || w == "." {
        return Some(String::new());
    }
    let (base, rest) = match w.strip_prefix("./") {
        Some(r) => (parent_of(note_rel).to_string(), r.trim_end_matches('/')),
        None => (String::new(), w.trim_matches('/')),
    };
    if rest.is_empty() {
        return Some(base);
    }
    let r = safe_rel(rest)?;
    Some(if base.is_empty() { r } else { format!("{base}/{r}") })
}

/// encodeURI for the markdown-link form, minus `(` `)` which would end the link target
pub fn enc_uri(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*';/?:@&=+$,#".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// the embed for a written file `name` at `path`: the full path when `taken` (another vault
/// file has that basename), wikilink or markdown link (useMarkdownLinks)
pub fn link_text(name: &str, path: &str, taken: bool, md_links: bool) -> String {
    let target = if taken { path } else { name };
    if md_links {
        format!("![]({})", enc_uri(target))
    } else {
        format!("![[{target}]]")
    }
}

/// app.json -> (attachmentFolderPath, useMarkdownLinks)
pub fn app_cfg_of(v: &Value) -> (String, bool) {
    (
        v.get("attachmentFolderPath").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        v.get("useMarkdownLinks").and_then(|x| x.as_bool()).unwrap_or(false),
    )
}

/// The paste over the Vault trait (the web backend). `note_rel` = the note's vault path
/// (`dir/N.md`, None = not a valid note name). The checks run in the desktop's order: type,
/// cap, magic, stamp, note (must exist as a file, no hidden component), folder (inside the
/// vault, created when missing, refused if a file is in the way), then the first free
/// candidate name. Nothing is written on any refusal.
#[allow(clippy::too_many_arguments)]
pub async fn paste_v(
    v: &dyn Vault,
    note_rel: Option<&str>,
    mime: &str,
    bytes: &[u8],
    stamp: &str,
    attach_cfg: &str,
    md_links: bool,
    taken: &dyn Fn(&str) -> bool,
) -> Result<Pasted, PasteErr> {
    let ext = check(mime, bytes, stamp)?;
    let base = format!("Pasted image {stamp}");
    if !name_ok(&base, ext) {
        return Err(PasteErr::Io("bad attachment name".into()));
    }
    let nrel = note_rel.filter(|n| !n.is_empty() && safe_rel(n).as_deref() == Some(*n)).ok_or(PasteErr::NoNote)?;
    if !matches!(v.stat(nrel).await, Ok(Some(m)) if !m.is_dir) {
        return Err(PasteErr::NoNote);
    }
    let dir = rel_dir(attach_cfg, nrel).ok_or(PasteErr::BadAttachDir)?;
    if !dir.is_empty() {
        match v.stat(&dir).await {
            Ok(Some(m)) if m.is_dir => {}
            Ok(None) => v.mkdir(&dir).await.map_err(|_| PasteErr::BadAttachDir)?,
            _ => return Err(PasteErr::BadAttachDir),
        }
    }
    for name in cand_names(&format!("{base}.{ext}")) {
        let rel = if dir.is_empty() { name.clone() } else { format!("{dir}/{name}") };
        match v.stat(&rel).await {
            Ok(None) => {}
            Ok(Some(_)) => continue,
            Err(e) => return Err(PasteErr::Io(e.to_string())),
        }
        v.write(&rel, bytes).await.map_err(|e| PasteErr::Io(e.to_string()))?;
        return Ok(Pasted { text: link_text(&name, &rel, taken(&name), md_links), path: rel });
    }
    Err(PasteErr::NoFreeName)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{block_ready, MemVault};

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRtest-bytes";
    const ST: &str = "20261026130118";

    fn vault() -> MemVault {
        let v = MemVault::new();
        block_ready(v.write("N.md", b"# N\n")).unwrap();
        block_ready(v.write("dir/M.md", b"# M\n")).unwrap();
        v
    }
    fn none(_: &str) -> bool {
        false
    }
    fn paste(v: &MemVault, note: &str, cfg: &str) -> Result<Pasted, PasteErr> {
        block_ready(paste_v(v, Some(note), "image/png", PNG, ST, cfg, false, &none))
    }

    #[test]
    fn png_stock_name_bytes_and_embed() {
        let v = vault();
        let p = paste(&v, "N.md", "").unwrap();
        assert_eq!(p, Pasted { text: "![[Pasted image 20261026130118.png]]".into(), path: "Pasted image 20261026130118.png".into() });
        assert_eq!(block_ready(v.read(&p.path)).unwrap(), PNG);
        let q = paste(&v, "N.md", "").unwrap();
        assert_eq!(q.text, "![[Pasted image 20261026130118 1.png]]");
        assert_eq!(block_ready(v.read("Pasted image 20261026130118.png")).unwrap(), PNG, "first file untouched");
        let m = block_ready(paste_v(&v, Some("N.md"), "image/png", PNG, ST, "", true, &none)).unwrap();
        assert_eq!(m.text, "![](Pasted%20image%2020261026130118%202.png)");
    }

    #[test]
    fn attachment_folder_forms() {
        assert_eq!(rel_dir("", "dir/M.md").as_deref(), Some(""));
        assert_eq!(rel_dir("/", "dir/M.md").as_deref(), Some(""));
        assert_eq!(rel_dir("att/sub", "dir/M.md").as_deref(), Some("att/sub"));
        assert_eq!(rel_dir("./", "dir/M.md").as_deref(), Some("dir"));
        assert_eq!(rel_dir("./img", "dir/M.md").as_deref(), Some("dir/img"));
        assert_eq!(rel_dir("./img", "N.md").as_deref(), Some("img"));
        assert_eq!(rel_dir("/att/", "N.md").as_deref(), Some("att"));
        assert_eq!(rel_dir("a//b/./c", "N.md").as_deref(), Some("a/b/c"));
        let v = vault();
        assert_eq!(paste(&v, "N.md", "att/sub").unwrap().path, "att/sub/Pasted image 20261026130118.png");
        assert_eq!(paste(&v, "dir/M.md", "./img").unwrap().path, "dir/img/Pasted image 20261026130118.png");
        let t = block_ready(paste_v(&v, Some("N.md"), "image/png", PNG, "20261026130119", "att", false, &|_| true)).unwrap();
        assert_eq!(t.text, "![[att/Pasted image 20261026130119.png]]");
        // a FILE where the folder should be: refused, nothing written
        block_ready(v.write("blocker", b"x")).unwrap();
        assert_eq!(paste(&v, "N.md", "blocker"), Err(PasteErr::BadAttachDir));
    }

    #[test]
    fn traversal_and_missing_note_refused() {
        assert_eq!(rel_dir("../out", "N.md"), None);
        assert_eq!(rel_dir("./../../x", "dir/M.md"), None);
        assert_eq!(rel_dir("a/../../b", "N.md"), None);
        assert_eq!(rel_dir(".obsidian", "N.md"), None);
        assert_eq!(rel_dir("att/.hidden", "N.md"), None);
        let v = vault();
        assert_eq!(paste(&v, "N.md", "../escape"), Err(PasteErr::BadAttachDir));
        assert_eq!(paste(&v, "../N.md", ""), Err(PasteErr::NoNote));
        assert_eq!(paste(&v, "Nope.md", ""), Err(PasteErr::NoNote));
        assert_eq!(paste(&v, ".obsidian/x.md", ""), Err(PasteErr::NoNote));
        assert_eq!(paste(&v, "dir", ""), Err(PasteErr::NoNote), "a folder is not a note");
        assert_eq!(block_ready(paste_v(&v, None, "image/png", PNG, ST, "", false, &none)), Err(PasteErr::NoNote));
        assert_eq!(block_ready(paste_v(&v, Some("N.md"), "image/png", PNG, "../../../x0000", "", false, &none)), Err(PasteErr::BadStamp));
        assert_eq!(block_ready(v.list("")).unwrap().len(), 2, "nothing written");
    }

    #[test]
    fn non_image_magic_empty_and_cap_refused() {
        let v = vault();
        for m in ["text/plain", "text/html", "image/svg+xml", "application/octet-stream", "image/jpeg", ""] {
            assert!(matches!(block_ready(paste_v(&v, Some("N.md"), m, PNG, ST, "", false, &none)), Err(PasteErr::NotImage(_))), "{m}");
        }
        assert_eq!(check("image/png", b"<svg onload=x>", ST), Err(PasteErr::BadMagic));
        assert_eq!(check("image/png", b"", ST), Err(PasteErr::Empty));
        let mut big = PNG.to_vec();
        big.resize(MAX_PASTE_BYTES as usize + 1, 0);
        assert_eq!(check("image/png", &big, ST), Err(PasteErr::TooBig(MAX_PASTE_BYTES + 1)));
        big.truncate(MAX_PASTE_BYTES as usize);
        assert_eq!(check("image/png", &big, ST), Ok("png"), "exactly the cap is allowed");
        assert!(b64_cap((MAX_PASTE_BYTES / 3 * 4 + 8) as usize).is_ok());
        assert!(matches!(b64_cap((MAX_PASTE_BYTES / 3 * 4 + 9) as usize), Err(PasteErr::TooBig(_))));
        assert_eq!(block_ready(v.list("")).unwrap().len(), 2, "a refused paste wrote nothing");
        assert_eq!(PasteErr::TooBig(33 * 1048576).say(), "the clipboard image (33 MB) is over the 32 MB limit");
    }

    #[test]
    fn stamp_checked() {
        let t = |y, mo, d, h, mi, s| Tm { y, mo, d, h, mi, s, ms: 0, off: 0, epoch_ms: 0 };
        assert_eq!(stamp(&t(2026, 10, 26, 13, 1, 18)).unwrap(), "20261026130118");
        assert_eq!(stamp(&t(-1, 1, 1, 0, 0, 0)), Err(PasteErr::BadStamp));
        assert_eq!(stamp(&t(2026, 13, 1, 0, 0, 0)), Err(PasteErr::BadStamp));
        assert_eq!(stamp(&t(2026, 1, 1, 24, 0, 0)), Err(PasteErr::BadStamp));
        assert_eq!(app_cfg_of(&serde_json::json!({"attachmentFolderPath": "att", "useMarkdownLinks": true})), ("att".into(), true));
        assert_eq!(app_cfg_of(&Value::Null), (String::new(), false));
    }
}
