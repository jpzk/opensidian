// SPDX-License-Identifier: GPL-3.0-or-later
/*! The platform-neutral half of canvas I/O (moved from src-tauri canvasfs.rs, wasm
   goal item 5): the canvas / media / attachment name rules and the two JSON
   transforms (file-card relink on rename, empty-document test). No file access:
   src-tauri canvasfs.rs keeps its fd-based vaultfs I/O and calls these; the web
   front end calls them over the Vault trait. Behaviour is byte-identical. */

use serde_json::Value;

/// the largest canvas file read or written (a canvas is JSON text)
pub const CANVAS_MAX: u64 = 16 << 20;
pub const EXT: &str = ".canvas";
/// the vault trash folder a deleted canvas moves to (same as a deleted note)
pub const TRASH: &str = ".trash";

/// the largest file canvas_attach writes
pub const ATTACH_MAX: u64 = 64 << 20;
/// the leaf extensions canvas_attach accepts (lower case, compared case-insensitively)
pub const ATTACH_EXT: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

pub fn is_canvas(n: &str) -> bool {
    n.ends_with(EXT) && n.len() > EXT.len()
}

/// goal cv-journeys: the audio / video types a file card plays (ui/plugins/canvas-cards.js AUD + VID). Images and
/// PDFs are listed by list_images (index::IMG_EXTS + EMBED_ONLY_EXTS); these are in no other listing.
pub const MEDIA_EXTS: [&str; 11] = ["mp3", "wav", "m4a", "ogg", "3gp", "flac", "mp4", "webm", "ogv", "mov", "mkv"];

pub fn is_media(n: &str) -> bool {
    n.rsplit_once('.').is_some_and(|(s, e)| !s.is_empty() && MEDIA_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

/* goal excal-core (develop 85f5af0d): the Excalidraw core plugin's PLAIN `.excalidraw` files (upstream JSON).
   The name rule and the size cap are shared: desktop canvasfs::excal_op (fd-based vaultfs) and the web
   twin crates/web canvas::excal_op (OPFS) read / write-existing / create-new exactly these leaves.
   `.excalidraw.md` drawings are notes (read_note / write_note). */
pub const EXCAL_EXT: &str = ".excalidraw";
/// the largest .excalidraw read or written (embedded images are data URLs inside the JSON)
pub const EXCAL_MAX: u64 = 64 << 20;

/// a leaf name that is a plain Excalidraw drawing: ends `.excalidraw` (any case) and has a stem
pub fn is_excal_leaf(leaf: &str) -> bool {
    leaf.to_ascii_lowercase().ends_with(EXCAL_EXT) && leaf.len() != EXCAL_EXT.len()
}

/// `text` with the "file" value of every file card (an object directly in the root's "nodes" array whose
/// "type" is "file") equal to `from` replaced by `to`; None when the text is not JSON or nothing matched.
/// A byte splice of those string tokens only: whitespace, key order, number spelling and every other
/// value stay exactly as they were.
pub fn relink_text(text: &str, from: &str, to: &str) -> Option<String> {
    serde_json::from_str::<serde::de::IgnoredAny>(text).ok()?;
    struct Obj {
        key: Option<String>,
        want_key: bool,
        card: bool,
        typ: Option<String>,
        file: Option<(usize, usize, String)>,
    }
    enum F {
        O(Obj),
        A,
    }
    let b = text.as_bytes();
    let (mut st, mut cuts, mut i): (Vec<F>, Vec<(usize, usize)>, usize) = (Vec::new(), Vec::new(), 0);
    while i < b.len() {
        match b[i] {
            b'{' => {
                let card = st.len() == 2
                    && matches!(st[1], F::A)
                    && matches!(&st[0], F::O(o) if o.key.as_deref() == Some("nodes"));
                st.push(F::O(Obj { key: None, want_key: true, card, typ: None, file: None }));
            }
            b'[' => st.push(F::A),
            b'}' => {
                if let Some(F::O(o)) = st.pop() {
                    if let (true, Some("file"), Some((s, e, f))) = (o.card, o.typ.as_deref(), o.file) {
                        if f == from {
                            cuts.push((s, e));
                        }
                    }
                }
            }
            b']' => {
                st.pop();
            }
            b':' => {
                if let Some(F::O(o)) = st.last_mut() {
                    o.want_key = false;
                }
            }
            b',' => {
                if let Some(F::O(o)) = st.last_mut() {
                    o.want_key = true;
                    o.key = None;
                }
            }
            b'"' => {
                let s = i;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                let e = i + 1;
                let val: String = serde_json::from_str(text.get(s..e)?).ok()?;
                if let Some(F::O(o)) = st.last_mut() {
                    if o.want_key {
                        o.key = Some(val);
                    } else if o.card && o.key.as_deref() == Some("type") {
                        o.typ = Some(val);
                    } else if o.card && o.key.as_deref() == Some("file") {
                        o.file = Some((s, e, val));
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    if cuts.is_empty() {
        return None;
    }
    let rep = serde_json::to_string(to).ok()?;
    let mut out = String::with_capacity(text.len() + cuts.len() * rep.len());
    let mut at = 0;
    for (s, e) in cuts {
        out.push_str(&text[at..s]);
        out.push_str(&rep);
        at = e;
    }
    out.push_str(&text[at..]);
    Some(out)
}

/// the empty JSON Canvas document: an object with no keys, or only an empty "nodes" and/or "edges" array
pub fn is_empty_doc(b: &[u8]) -> bool {
    match serde_json::from_slice::<Value>(b) {
        Ok(Value::Object(m)) => m.iter().all(|(k, v)| (k == "nodes" || k == "edges") && v.as_array().is_some_and(|a| a.is_empty())),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(is_canvas("a/b.canvas") && !is_canvas(".canvas") && !is_canvas("a.md"));
        assert!(is_media("x/Song.MP3") && !is_media(".mp3") && !is_media("a.png"));
        assert!(is_excal_leaf("A.excalidraw") && is_excal_leaf("B.Excalidraw") && !is_excal_leaf(".excalidraw"));
        assert!(!is_excal_leaf("D.excalidraw.md") && !is_excal_leaf("C.canvas") && !is_excal_leaf("excalidraw"));
    }

    #[test]
    fn relink_splices_only_file_cards() {
        let t = "{\"nodes\":[ {\"type\":\"file\",\"file\":\"a.md\"}, {\"type\":\"text\",\"file\":\"a.md\"} ],\"x\":{\"file\":\"a.md\"}}";
        let out = relink_text(t, "a.md", "b \"q\".md").unwrap();
        assert_eq!(out, "{\"nodes\":[ {\"type\":\"file\",\"file\":\"b \\\"q\\\".md\"}, {\"type\":\"text\",\"file\":\"a.md\"} ],\"x\":{\"file\":\"a.md\"}}");
        assert!(relink_text(t, "zz.md", "b.md").is_none());
        assert!(relink_text("not json", "a", "b").is_none());
    }

    #[test]
    fn empty_doc() {
        assert!(is_empty_doc(b"{}") && is_empty_doc(b"{\"nodes\":[],\"edges\":[]}"));
        assert!(!is_empty_doc(b"{\"nodes\":[1]}") && !is_empty_doc(b"[]") && !is_empty_doc(b"{\"x\":[]}"));
    }
}
