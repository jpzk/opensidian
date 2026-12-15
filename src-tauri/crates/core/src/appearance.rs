// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* The font rows of Settings > Appearance on the web build: the pure half of the desktop's
   src-tauri themefs.rs fonts / set_font (goal fontset + #416 accent + #439 window corners +
   #538 cursor style), on the vault's Obsidian file `.obsidian/appearance.json`. Same rules as
   the desktop: absent file = every default; a file that exists but is not a JSON object is
   REFUSED (never written over); a write MERGES one key (unknown keys round-trip) and a no-change
   write leaves the bytes alone; the serializer is Obsidian's layout (2-space indent, no trailing
   newline). Values are checked BEFORE the file is read. The desktop keeps its fd-based
   themefs.rs (byte-identical rules, pinned by the tests below against the same literals). */
use serde_json::{Map, Value};

pub const APPEARANCE_REL: &str = ".obsidian/appearance.json";

/// (kind, appearance.json key) of the three font families (themefs::FONT_KEYS)
pub const FONT_KEYS: [(&str, &str); 3] = [
    ("interface", "interfaceFontFamily"),
    ("text", "textFontFamily"),
    ("monospace", "monospaceFontFamily"),
];
/// issue #416: Accent color, read and written with the font keys (themefs::ACCENT_KIND)
pub const ACCENT_KIND: (&str, &str) = ("accent", "accentColor");
/// issue #439: Window corners, kind "corners" ("round" | "square", absent = round)
pub const WC_KEY: &str = "opensidianWindowCorners";
/// issue #538: Cursor style, kind "caret" (DECSCUSR 0..6, absent / unknown = 0 Default)
pub const CS_KEY: &str = "opensidianCaretStyle";

/// "" or "#rrggbb" (lowercase hex): the only accent the app writes (themefs::accent_ok)
pub fn accent_ok(v: &str) -> bool {
    v.is_empty() || (v.len() == 7 && v.starts_with('#') && v[1..].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// the file's object: None / "" (absent) = empty; anything that is not a JSON object = Err (refuse)
pub fn parse(body: Option<&str>) -> Result<Map<String, Value>, String> {
    let Some(b) = body.filter(|b| !b.trim().is_empty()) else { return Ok(Map::new()) };
    match serde_json::from_str::<Value>(b) {
        Ok(Value::Object(o)) => Ok(o),
        Ok(_) => Err("appearance.json is not a JSON object — refusing to touch it".into()),
        Err(e) => Err(format!("appearance.json does not parse ({e}) — refusing to touch it")),
    }
}

/// Obsidian's layout: 2-space indent, ": ", no trailing newline (themefs::write_appearance)
pub fn serialize(m: &Map<String, Value>) -> String {
    serde_json::to_string_pretty(&Value::Object(m.clone())).unwrap_or_else(|_| "{}".into())
}

/// "round" | "square" (absent / unknown / not a string = "round")
pub fn window_corners(m: &Map<String, Value>) -> &'static str {
    match m.get(WC_KEY).and_then(Value::as_str) {
        Some("square") => "square",
        _ => "round",
    }
}

/// 0..=6 (absent / unknown / not an integer = 0, Default)
pub fn caret_style(m: &Map<String, Value>) -> u8 {
    match m.get(CS_KEY).and_then(Value::as_u64) {
        Some(n) if n <= 6 => n as u8,
        _ => 0,
    }
}

/// the desktop get_fonts answer: interface / text / monospace / accent (raw string, absent = ""),
/// corners, caret (a digit as a string)
pub fn fonts_of(m: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (kind, key) in FONT_KEYS.iter().chain(std::iter::once(&ACCENT_KIND)) {
        out.insert((*kind).into(), Value::String(m.get(*key).and_then(Value::as_str).unwrap_or("").to_string()));
    }
    out.insert("corners".into(), Value::String(window_corners(m).into()));
    out.insert("caret".into(), Value::String(caret_style(m).to_string()));
    out
}

/// (key, value to store) of one set_font write, checked before any read (the desktop errors)
pub fn check(kind: &str, value: &str) -> Result<(&'static str, Value), String> {
    match kind {
        "corners" if value == "round" || value == "square" => Ok((WC_KEY, Value::String(value.into()))),
        "corners" => Err(format!("window corners {value:?} is not round or square")),
        "caret" => match value.as_bytes() {
            [d @ b'0'..=b'6'] => Ok((CS_KEY, Value::from(u64::from(d - b'0')))),
            _ => Err(format!("cursor style {value:?} is not 0..6")),
        },
        "accent" if !accent_ok(value) => Err(format!("accent color {value:?} is not #rrggbb")),
        _ => FONT_KEYS
            .iter()
            .chain(std::iter::once(&ACCENT_KIND))
            .find(|(k, _)| *k == kind)
            .map(|(_, key)| (*key, Value::String(value.into())))
            .ok_or_else(|| format!("unknown font kind {kind:?}")),
    }
}

/// merge one checked (key, value) into the object; false = it already held it (no write)
pub fn merge(m: &mut Map<String, Value>, key: &str, v: Value) -> bool {
    if m.get(key) == Some(&v) {
        return false;
    }
    m.insert(key.into(), v);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fonts_corners_and_caret_read_with_defaults() {
        let m = parse(None).unwrap();
        let f = fonts_of(&m);
        for k in ["interface", "text", "monospace", "accent"] {
            assert_eq!(f[k], "", "{k}");
        }
        assert_eq!((f["corners"].as_str(), f["caret"].as_str()), (Some("round"), Some("0")));
        let m = parse(Some(r##"{"textFontFamily":"Inter","accentColor":"#ABC","opensidianCaretStyle":5,"opensidianWindowCorners":"square","x":1}"##)).unwrap();
        let f = fonts_of(&m);
        assert_eq!((f["text"].as_str(), f["accent"].as_str(), f["caret"].as_str(), f["corners"].as_str()), (Some("Inter"), Some("#ABC"), Some("5"), Some("square")));
        for raw in [r#"{"opensidianCaretStyle":7}"#, r#"{"opensidianCaretStyle":"3"}"#, r#"{"opensidianCaretStyle":-1}"#, r#"{"opensidianCaretStyle":2.5}"#] {
            assert_eq!(caret_style(&parse(Some(raw)).unwrap()), 0, "{raw} did not read as Default");
        }
        assert!(parse(Some("[1]")).is_err() && parse(Some("{nope")).is_err(), "a non-object file must be refused");
    }

    #[test]
    fn writes_are_checked_merged_and_byte_stable() {
        assert_eq!(check("caret", "5"), Ok((CS_KEY, Value::from(5u64))));
        for bad in ["7", "", "05", "a", "-1", " 5"] {
            assert!(check("caret", bad).is_err(), "caret {bad:?} accepted");
        }
        assert!(check("corners", "square").is_ok() && check("corners", "oval").is_err());
        assert!(check("accent", "#a1b2c3").is_ok() && check("accent", "").is_ok() && check("accent", "#ABCDEF").is_err() && check("accent", "red").is_err());
        assert_eq!(check("text", "Inter").map(|r| r.0), Ok("textFontFamily"));
        assert!(check("palette", "x").is_err());
        let mut m = parse(Some(r#"{"cssTheme":"Minimal"}"#)).unwrap();
        let (k, v) = check("caret", "3").unwrap();
        assert!(merge(&mut m, k, v.clone()));
        assert!(!merge(&mut m, k, v), "a no-change write must not rewrite the file");
        assert_eq!(serialize(&m), "{\n  \"cssTheme\": \"Minimal\",\n  \"opensidianCaretStyle\": 3\n}");
    }
}
