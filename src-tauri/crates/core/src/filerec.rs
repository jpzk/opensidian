// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! File recovery, the pure parts both front ends share: the settings file
//! (`.obsidian/file-recovery.json`), the core plugin switch, which files get
//! snapshots, the modal's size unit and the "Show changes" line diff.
//! The desktop snapshot store (src-tauri history/ + filehist.rs) and the web
//! store (crates/web filehist.rs, over the Vault trait) both call these.

/// Files that get snapshots (stock: Markdown, plus canvas and base files;
/// the extension in any case).
pub fn is_note(path: &str) -> bool {
    let l = path.to_ascii_lowercase();
    l.ends_with(".md") || l.ends_with(".canvas") || l.ends_with(".base")
}

// ---- File recovery settings + the stock-visible policy ---------------------

/// Stock 1.13.7 defaults (RECON A2): snapshot interval 5 min, history 7 days.
pub const DEFAULT_INTERVAL_MINUTES: f64 = 5.0;
pub const DEFAULT_KEEP_DAYS: u64 = 7;
/// Upper bounds a write may store (one year); a larger value in a file read
/// from disk is clamped, never an error.
pub const MAX_INTERVAL_MINUTES: u64 = 525_600;
pub const MAX_KEEP_DAYS: u64 = 36_500;

/// `.obsidian/file-recovery.json`, stock's shape `{"intervalMinutes":N,"keepDays":N}`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// minutes; a fraction is honoured as stock does (0.25 = a 15 s throttle, FR-TRIG-20)
    pub interval_minutes: f64,
    /// days, fractions honoured (FR-STORE-23: 1.5 = 36 h)
    pub keep_days: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { interval_minutes: DEFAULT_INTERVAL_MINUTES, keep_days: DEFAULT_KEEP_DAYS as f64 }
    }
}

impl Settings {
    /// Lenient read: a missing / non-integer key falls back to its default
    /// (a hand-edited file never switches history off).
    pub fn from_json(v: &serde_json::Value) -> Settings {
        let d = Settings::default();
        let num = |k: &str| v.get(k).and_then(serde_json::Value::as_f64).filter(|f| f.is_finite() && *f >= 0.0);
        Settings {
            interval_minutes: num("intervalMinutes").map_or(d.interval_minutes, |n| n.min(MAX_INTERVAL_MINUTES as f64)),
            keep_days: Settings::days(v.get("keepDays")).unwrap_or(d.keep_days),
        }
    }

    /// keepDays as stock reads it: a JSON number >= 1, fraction honoured
    /// (FR-STORE-23: 1.5 = 36 h); 0 / negative / < 1 (0.5) / not a number
    /// = the default (FR-STORE-24). Clamped to MAX_KEEP_DAYS.
    fn days(x: Option<&serde_json::Value>) -> Option<f64> {
        x?.as_f64().filter(|f| f.is_finite() && *f >= 1.0).map(|f| f.min(MAX_KEEP_DAYS as f64))
    }

    pub fn interval_ms(&self) -> u64 {
        // from_json keeps it finite and >= 0; the cast saturates anyway
        (self.interval_minutes * 60_000.0).round() as u64
    }
}

/// The File recovery core plugin switch (RECON A1: ON by default). Only an
/// explicit `"file-recovery": false` in .obsidian/core-plugins.json turns it
/// off; a missing / unreadable file or key reads as ON.
pub fn plugin_on(core_plugins: &serde_json::Value) -> bool {
    core_plugins.get("file-recovery").and_then(serde_json::Value::as_bool) != Some(false)
}

/// FR-TYPES-01: a row's size is the length of the snapshot's DECODED text in
/// UTF-16 code units (what a JS string length reports), not its byte count.
/// Invalid UTF-8 decodes lossily (one U+FFFD per bad sequence, as the WHATWG
/// decoder does); a leading BOM is not text.
pub fn text_units(b: &[u8]) -> u64 {
    let b = b.strip_prefix(&[0xef, 0xbb, 0xbf][..]).unwrap_or(b);
    if b.is_ascii() {
        return b.len() as u64;
    }
    String::from_utf8_lossy(b).encode_utf16().count() as u64
}

// ---- "Show changes" (stock A12): line diff vs the next older snapshot ------

/// One line of the inline diff: "eq" | "del" (red, removed) | "ins" (green, added).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DiffLine {
    pub op: &'static str,
    pub text: String,
}

/// LCS cells above this fall back to "all old removed, all new added".
const DIFF_CELLS_MAX: usize = 4_000_000;

/// Line-level diff old -> new (stock A12 is line based). Common prefix and
/// suffix are trimmed first, the middle is an LCS table; a pathological
/// middle (> DIFF_CELLS_MAX cells) degrades to delete-all + insert-all.
pub fn line_diff(old: &str, new: &str) -> Vec<DiffLine> {
    // a final newline ends the last line, it does not open an empty one
    // (FR-TYPES-10: one changed line of "x…\n" diffs as exactly "-" and "+")
    fn lines(t: &str) -> Vec<&str> {
        let t = t.strip_suffix('\n').unwrap_or(t);
        if t.is_empty() { vec![] } else { t.split('\n').collect() }
    }
    let (a, b) = (lines(old), lines(new));
    let mut p = 0;
    while p < a.len() && p < b.len() && a[p] == b[p] {
        p += 1;
    }
    let mut s = 0;
    while s < a.len() - p && s < b.len() - p && a[a.len() - 1 - s] == b[b.len() - 1 - s] {
        s += 1;
    }
    let (am, bm) = (&a[p..a.len() - s], &b[p..b.len() - s]);
    let line = |op, t: &str| DiffLine { op, text: t.to_string() };
    let mut out: Vec<DiffLine> = a[..p].iter().map(|&t| line("eq", t)).collect();
    let (n, m) = (am.len(), bm.len());
    if (n + 1).saturating_mul(m + 1) > DIFF_CELLS_MAX {
        out.extend(am.iter().map(|&t| line("del", t)));
        out.extend(bm.iter().map(|&t| line("ins", t)));
    } else {
        // l[i][j] = LCS length of am[i..] and bm[j..]
        let w = m + 1;
        let mut l = vec![0u32; (n + 1) * w];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                l[i * w + j] = if am[i] == bm[j] { l[(i + 1) * w + j + 1] + 1 } else { l[(i + 1) * w + j].max(l[i * w + j + 1]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n || j < m {
            if i < n && j < m && am[i] == bm[j] {
                out.push(line("eq", am[i]));
                i += 1;
                j += 1;
            } else if i < n && (j == m || l[(i + 1) * w + j] >= l[i * w + j + 1]) {
                // removed lines first on a tie: "- old" above "+ new"
                out.push(line("del", am[i]));
                i += 1;
            } else {
                out.push(line("ins", bm[j]));
                j += 1;
            }
        }
    }
    out.extend(a[a.len() - s..].iter().map(|&t| line("eq", t)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;

    fn ops(d: &[DiffLine]) -> Vec<String> {
        d.iter().map(|l| format!("{} {}", l.op, l.text)).collect()
    }

    #[test]
    fn settings_defaults_are_stock_and_reads_are_lenient() {
        assert_eq!(Settings::default(), Settings { interval_minutes: 5.0, keep_days: 7.0 });
        let s = Settings::from_json(&serde_json::json!({"intervalMinutes": 1, "keepDays": 30}));
        assert_eq!(s, Settings { interval_minutes: 1.0, keep_days: 30.0 });
        // hand-edited junk never switches history off
        let s = Settings::from_json(&serde_json::json!({"intervalMinutes": "x", "keepDays": 0}));
        assert_eq!(s, Settings::default());
        assert_eq!(Settings::from_json(&serde_json::json!({})), Settings::default());
        assert_eq!(Settings::from_json(&serde_json::json!({"keepDays": 1e12})).keep_days, MAX_KEEP_DAYS as f64);
        assert_eq!(Settings { interval_minutes: 2.0, keep_days: 1.0 }.interval_ms(), 2 * MIN);
    }

    #[test]
    fn line_diff_is_line_level_and_minimal() {
        assert_eq!(ops(&line_diff("a\nb\nc", "a\nB\nc")), ["eq a", "del b", "ins B", "eq c"]);
        assert_eq!(ops(&line_diff("", "x\ny")), ["ins x", "ins y"]);
        assert_eq!(ops(&line_diff("x", "")), ["del x"]);
        assert_eq!(ops(&line_diff("same", "same")), ["eq same"]);
        assert_eq!(ops(&line_diff("1\n2\n3\n4", "1\n3\n4\n5")), ["eq 1", "del 2", "eq 3", "eq 4", "ins 5"]);
        // every old line is accounted for exactly once (eq/del), every new line (eq/ins)
        let (a, b) = ("p\nq\nr\ns\nt", "q\nx\ns\nt\nu\np");
        let d = line_diff(a, b);
        let old: Vec<&str> = d.iter().filter(|l| l.op != "ins").map(|l| l.text.as_str()).collect();
        let new: Vec<&str> = d.iter().filter(|l| l.op != "del").map(|l| l.text.as_str()).collect();
        assert_eq!(old.join("\n"), a);
        assert_eq!(new.join("\n"), b);
    }

    #[test]
    fn plugin_switch_is_on_unless_explicitly_false() {
        assert!(plugin_on(&serde_json::json!({})));
        assert!(plugin_on(&serde_json::json!({"canvas": false})));
        assert!(plugin_on(&serde_json::json!({"file-recovery": true})));
        assert!(!plugin_on(&serde_json::json!({"file-recovery": false})));
    }

    #[test]
    fn fr_types_01_size_is_utf16_units_of_the_decoded_text() {
        // stock: 10-byte "ä€😀\n" -> 5 units; 19 / 29 byte Uni.md -> 14 / 23
        assert_eq!(text_units("ä€😀\n".as_bytes()), 5);
        assert_eq!(text_units(b"# h\xc3\xa9llo \xf0\x9f\x98\x80 \xd7\xa2\xd7\x91\n"), 14);
        assert_eq!(text_units(b"# h\xc3\xa9llo \xf0\x9f\x98\x80 \xd7\xa2\xd7\x91\nzweite \xc3\xbc\n"), 23);
        assert_eq!(text_units(b""), 0);
        // invalid UTF-8: one replacement char per bad byte (latin-1 "# caf\xe9\nna\xefve\n" = 13 units)
        assert_eq!(text_units(b"# caf\xe9\nna\xefve\n"), 13);
        // NUL and CR are text
        assert_eq!(text_units(b"# C\r\n\r\nline\r\n"), 13);
        assert_eq!(text_units(b"# nul\na\0b\n"), 10);
        // the BOM is not text
        assert_eq!(text_units(b"\xef\xbb\xbf# BOM\n"), 6);
    }

    #[test]
    fn fr_types_10_a_final_newline_opens_no_empty_line() {
        let a = format!("{}MID{}\n", "x".repeat(100_000), "x".repeat(99_997));
        let b = format!("{}NEW{}\n", "x".repeat(100_000), "x".repeat(99_997));
        let kinds: Vec<&str> = line_diff(&a, &b).iter().map(|l| l.op).collect();
        assert_eq!(kinds, ["del", "ins"]);
        assert_eq!(ops(&line_diff("a\nb\n", "a\nB\n")), ["eq a", "del b", "ins B"]);
        assert_eq!(ops(&line_diff("", "x\n")), ["ins x"]);
        assert_eq!(ops(&line_diff("x\n\n", "x\n")), ["eq x", "del "]);
    }

    #[test]
    fn is_note_is_md_canvas_base_in_any_case() {
        for p in ["a.md", "d/B.MD", "c.canvas", "x.Base"] {
            assert!(is_note(p), "{p}");
        }
        for p in ["a.txt", "md", "a.md.png", ""] {
            assert!(!is_note(p), "{p}");
        }
    }
}
