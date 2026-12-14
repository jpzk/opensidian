// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* drop — the rules for files dropped from the OS into the WEB build (web-drop).
   Pure: no I/O. crates/web stages the dropped bytes and writes through the Vault
   trait; everything that decides WHETHER and UNDER WHICH NAME a dropped file
   lands lives here, so it is unit-tested without a browser.

   The desktop drop (src-tauri main.rs attach_drop, R31) keeps its own code: it
   works on paths (symlinks, O_NOFOLLOW, renameat2) that do not exist in a
   browser. These rules mirror it, check for check:
     S3 NAME  the basename is attacker-controlled text: one component, no '/' or
              '\', no NUL / control chars, not hidden ('.'-prefixed: never a config
              dir like .obsidian), not '.' / '..'. Web adds: no bidi / invisible
              format chars (U+202E "evil\u{202E}gnp.png" shows as "evilpng.png").
     S4 TYPE  an extension allowlist (images + pdf as on desktop; web adds .md and
              .canvas as LINKS, see docs/web/drop.md §4); a .pdf must start %PDF-,
              a .md must be UTF-8, a .canvas must parse as JSON.
     CAP      per type, checked on the size BEFORE the bytes are read (the shim
              asks cap_for first) and again on the bytes.
     S5       never an overwrite: cand_names gives "stem N.ext" candidates, the
              caller takes the first one that is free.
   Refusal sentences are the desktop's wording (Refused::say). */

use crate::canvas::CANVAS_MAX;
use crate::render::PDF_EXT;

/// desktop main.rs MAX_IMG_BYTES
pub const MAX_IMG_BYTES: u64 = 32 * 1024 * 1024;
/// desktop pdf.rs MAX_PDF_BYTES
pub const MAX_PDF_BYTES: u64 = 256 * 1024 * 1024;
/// a dropped note: the canvas cap (a note larger than this is not something one drops)
pub const MAX_MD_BYTES: u64 = 16 * 1024 * 1024;
/// desktop IMG_TYPES
pub const IMG_EXTS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "svg"];
/// one drop: at most this many entries (desktop dropticket MAX_PATHS order of magnitude)
pub const MAX_ENTRIES: usize = 256;
/// one drop: at most this many bytes staged in memory in total (a browser holds them in RAM)
pub const MAX_STAGED_BYTES: u64 = 512 * 1024 * 1024;
/// longest basename we create (the usual NAME_MAX)
pub const MAX_NAME_BYTES: usize = 255;

/// what a dropped file becomes in the text: an embed (images, pdf) or a link (notes, boards)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Embed,
    NoteLink,
    FileLink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    None,
    Pdf,
    Utf8,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    pub cap: u64,
    pub check: Check,
    pub form: Form,
}

/// why one dropped file was refused (desktop main.rs Refused, the variants a browser can hit)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    NotAFile,
    BadName,
    BadExt(String),
    BadMagic(String),
    TooBig(u64, u64),
    NoFreeName,
    Io(String),
}

impl Refused {
    /// the sentence the UI shows (desktop Refused::say wording)
    pub fn say(&self, name: &str) -> String {
        match self {
            Refused::NotAFile => format!("{name}: not a regular file"),
            Refused::BadName => format!("{name}: unsafe file name"),
            Refused::BadExt(e) => format!("{name}: .{e} is not a file type Opensidian can attach"),
            Refused::BadMagic(e) => format!("{name}: not a .{e} file (its content does not match the extension)"),
            Refused::TooBig(n, cap) => format!("{name}: {} MB is over the {} MB limit", n / 1048576, cap / 1048576),
            Refused::NoFreeName => format!("{name}: no free file name left in the attachment folder"),
            Refused::Io(e) => format!("{name}: could not be written ({e})"),
        }
    }
}

/// bidi controls and invisible format characters: they make a name display as
/// something other than what it is (U+202E RIGHT-TO-LEFT OVERRIDE flips "gnp.exe")
pub fn is_deceptive(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180F}'
        | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}'
        | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}' | '\u{E0000}'..='\u{E0FFF}')
}

/// S3: the dropped basename -> the name we are willing to create, or None
pub fn safe_name(name: &str) -> Option<&str> {
    if name.is_empty() || name.len() > MAX_NAME_BYTES || name == "." || name == ".." {
        return None;
    }
    if name.starts_with('.') || name.starts_with(' ') || name.ends_with(' ') || name.ends_with('.') {
        return None;
    }
    if name.chars().any(|c| c == '/' || c == '\\' || c == ':' || c.is_control() || is_deceptive(c)) {
        return None;
    }
    Some(name)
}

/// the lower-case extension ("" when none)
pub fn ext_of(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => e.to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// S4: the rule for an extension, or None (refused)
pub fn rule(ext: &str) -> Option<Rule> {
    if IMG_EXTS.contains(&ext) {
        return Some(Rule { cap: MAX_IMG_BYTES, check: Check::None, form: Form::Embed });
    }
    match ext {
        e if e == PDF_EXT => Some(Rule { cap: MAX_PDF_BYTES, check: Check::Pdf, form: Form::Embed }),
        "md" => Some(Rule { cap: MAX_MD_BYTES, check: Check::Utf8, form: Form::NoteLink }),
        "canvas" => Some(Rule { cap: CANVAS_MAX, check: Check::Json, form: Form::FileLink }),
        _ => None,
    }
}

/// the byte cap for a dropped name: 0 = refused before reading anything (bad
/// name or type). The shim reads a file's bytes only when 0 < size <= cap.
pub fn cap_for(name: &str) -> u64 {
    match safe_name(name).and_then(|n| rule(&ext_of(n))) {
        Some(r) => r.cap,
        None => 0,
    }
}

/// S3 + S4 + CAP on the declared size (before the bytes): the safe name and its rule
pub fn admit(name: &str, size: u64) -> Result<(&str, Rule), Refused> {
    let n = safe_name(name).ok_or(Refused::BadName)?;
    let ext = ext_of(n);
    let r = rule(&ext).ok_or(Refused::BadExt(ext))?;
    if size > r.cap {
        return Err(Refused::TooBig(size, r.cap));
    }
    Ok((n, r))
}

/// CAP again on the bytes, and the content check of the type
pub fn check_bytes(name: &str, r: Rule, data: &[u8]) -> Result<(), Refused> {
    let n = data.len() as u64;
    if n > r.cap {
        return Err(Refused::TooBig(n, r.cap));
    }
    let ext = ext_of(name);
    let ok = match r.check {
        Check::None => true,
        Check::Pdf => data.starts_with(b"%PDF-"),
        Check::Utf8 => std::str::from_utf8(data).is_ok(),
        Check::Json => serde_json::from_slice::<serde_json::Value>(data).map(|v| v.is_object()).unwrap_or(false),
    };
    if ok { Ok(()) } else { Err(Refused::BadMagic(ext)) }
}

/// S5 collision candidates, desktop cand_names: "a.png", "a 1.png", ... "a 999.png"
pub fn cand_names(name: &str) -> impl Iterator<Item = String> {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    let name = name.to_string();
    (0..1000).map(move |n| if n == 0 { name.clone() } else { format!("{stem} {n}{ext}") })
}

/// the text a landed file contributes: `![[x.png]]` (desktop), `[[note]]` for a .md
/// (the wikilink form of notes: no extension), `[[b.canvas]]` for a board
pub fn link_text(name: &str, form: Form) -> String {
    match form {
        Form::Embed => format!("![[{name}]]"),
        Form::NoteLink => format!("[[{}]]", name.strip_suffix(".md").or_else(|| name.strip_suffix(".MD")).unwrap_or(name)),
        Form::FileLink => format!("[[{name}]]"),
    }
}

/// a vault-relative folder a drop may write into: normalised, and no component
/// hidden ('.'-prefixed: .obsidian, .trash, .git ...). "" = the vault root.
pub fn safe_dir(dir: &str) -> Option<String> {
    let d = crate::vault::norm(dir).ok()?;
    if d.split('/').any(|c| c.starts_with('.') || c.chars().any(|ch| ch.is_control() || is_deceptive(ch))) {
        return None;
    }
    Some(d)
}

/// desktop attach_dir: `.obsidian/app.json` attachmentFolderPath. Empty, "/" or "."
/// = the vault root; a note-relative "./x" or anything not a safe vault folder
/// falls back to the root WITH a notice, never silently. -> (dir, notice)
pub fn attach_dir(app_json: Option<&str>) -> (String, Option<String>) {
    let want = app_json
        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        .and_then(|v| v.get("attachmentFolderPath")?.as_str().map(str::to_string))
        .unwrap_or_default();
    let want = want.trim();
    if want.is_empty() || want == "/" || want == "." {
        return (String::new(), None);
    }
    match (!want.starts_with("./")).then(|| safe_dir(want)).flatten() {
        Some(d) => (d, None),
        None => (String::new(), Some(format!("attachmentFolderPath {want:?} is not supported — attaching to the vault root"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_traversal_hidden_control_bidi_are_refused() {
        for bad in ["", ".", "..", "../up.png", "a/b.png", "a\\b.png", ".hidden.png", ".obsidian", "nul\0.png", "tab\t.png",
                    "evil\u{202E}gnp.png", "zw\u{200B}.png", "bom\u{FEFF}.png", "c:x.png", " lead.png", "trail.png ", "dot.png."] {
            assert_eq!(safe_name(bad), None, "{bad:?}");
            assert_eq!(cap_for(bad), 0, "{bad:?}");
        }
        assert_eq!(safe_name(&"a".repeat(256)), None);
        for good in ["img.png", "Ünïcødé 写真.JPG", "my doc (1).pdf", "a.b.c.md"] {
            assert_eq!(safe_name(good), Some(good));
        }
    }

    #[test]
    fn types_and_caps() {
        assert_eq!(cap_for("a.png"), MAX_IMG_BYTES);
        assert_eq!(cap_for("a.SVG"), MAX_IMG_BYTES);
        assert_eq!(cap_for("a.pdf"), MAX_PDF_BYTES);
        assert_eq!(cap_for("a.md"), MAX_MD_BYTES);
        assert_eq!(cap_for("b.canvas"), CANVAS_MAX);
        for refused in ["page.html", "x.htm", "run.exe", "a.zip", "noext", "a.js", "a.xhtml"] {
            assert_eq!(cap_for(refused), 0, "{refused}");
        }
        assert_eq!(admit("page.html", 1), Err(Refused::BadExt("html".into())));
        assert_eq!(admit("big.png", MAX_IMG_BYTES + 1), Err(Refused::TooBig(MAX_IMG_BYTES + 1, MAX_IMG_BYTES)));
        assert_eq!(admit("../up.png", 1), Err(Refused::BadName));
        assert!(admit("ok.png", MAX_IMG_BYTES).is_ok());
        assert_eq!(Refused::TooBig(33 << 20, MAX_IMG_BYTES).say("big.png"), "big.png: 33 MB is over the 32 MB limit");
        assert_eq!(Refused::BadExt("html".into()).say("page.html"), "page.html: .html is not a file type Opensidian can attach");
    }

    #[test]
    fn content_checks() {
        let r = |n: &str| rule(&ext_of(n)).unwrap();
        assert!(check_bytes("d.pdf", r("d.pdf"), b"%PDF-1.4\n").is_ok());
        assert_eq!(check_bytes("d.pdf", r("d.pdf"), b"MZ\x90"), Err(Refused::BadMagic("pdf".into())));
        assert!(check_bytes("n.md", r("n.md"), "# hi ✓".as_bytes()).is_ok());
        assert_eq!(check_bytes("n.md", r("n.md"), b"\xff\xfe"), Err(Refused::BadMagic("md".into())));
        assert!(check_bytes("b.canvas", r("b.canvas"), br#"{"nodes":[]}"#).is_ok());
        assert!(check_bytes("b.canvas", r("b.canvas"), b"[1]").is_err());
        let big = vec![0u8; (MAX_IMG_BYTES + 1) as usize];
        assert!(matches!(check_bytes("a.png", r("a.png"), &big), Err(Refused::TooBig(..))));
    }

    #[test]
    fn collisions_and_links() {
        let c: Vec<String> = cand_names("img.png").take(3).collect();
        assert_eq!(c, ["img.png", "img 1.png", "img 2.png"]);
        assert_eq!(cand_names("README").nth(1).unwrap(), "README 1");
        assert_eq!(cand_names("x").count(), 1000);
        assert_eq!(link_text("img 1.png", Form::Embed), "![[img 1.png]]");
        assert_eq!(link_text("ref.md", Form::NoteLink), "[[ref]]");
        assert_eq!(link_text("b.canvas", Form::FileLink), "[[b.canvas]]");
    }

    #[test]
    fn dirs_never_hidden_or_outside() {
        assert_eq!(safe_dir(""), Some(String::new()));
        assert_eq!(safe_dir("Inbox/"), Some("Inbox".into()));
        assert_eq!(safe_dir("a/b"), Some("a/b".into()));
        for bad in ["..", "a/../..", ".obsidian", "a/.git", "/etc:x", "a\\b"] {
            assert_eq!(safe_dir(bad), None, "{bad}");
        }
        assert_eq!(attach_dir(None), (String::new(), None));
        assert_eq!(attach_dir(Some(r#"{"attachmentFolderPath":"attachments"}"#)), ("attachments".into(), None));
        assert_eq!(attach_dir(Some(r#"{"attachmentFolderPath":"/"}"#)), (String::new(), None));
        for bad in [".obsidian", "../x", "./sub", ".obsidian/plugins"] {
            let (d, n) = attach_dir(Some(&format!(r#"{{"attachmentFolderPath":"{bad}"}}"#)));
            assert_eq!(d, "", "{bad}");
            assert!(n.is_some(), "{bad}");
        }
    }
}
