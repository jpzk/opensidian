// SPDX-License-Identifier: GPL-3.0-or-later
//! Names an agent gives itself (`clientInfo.name`, a `--client` argument) and
//! tool names it calls: made plain text once, when they come in, and only that
//! form is kept and shown (feed, dialogs, provenance, proposals, title).

/// Longest name kept, in characters.
pub const NAME_MAX: usize = 64;

/// Characters that take no space or change the direction of the text around
/// them (Unicode format characters, invisible fillers, variation selectors,
/// line and paragraph separators). Control characters are handled apart.
/// The app's window title drops these too.
pub fn invisible(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x034F | 0x061C | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180E | 0x3164 | 0xFFA0
        | 0x0600..=0x0605 | 0x06DD | 0x070F | 0x0890..=0x0891 | 0x08E2
        | 0x180B..=0x180F
        | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F
        | 0xFE00..=0xFE0F | 0xFEFF | 0xFFF9..=0xFFFB
        | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A
        | 0xE0000..=0xE0FFF)
}

/// The name as kept and shown: control and invisible characters dropped,
/// every run of whitespace one space, no space at either end, at most `max`
/// characters; "unknown" when nothing is left.
pub fn shown_name(raw: &str, max: usize) -> String {
    let mut out = String::new();
    let mut n = 0;
    let mut gap = false;
    for c in raw.chars() {
        if c.is_whitespace() {
            gap = !out.is_empty();
            continue;
        }
        if c.is_control() || invisible(c) {
            continue;
        }
        if gap {
            if n + 1 >= max {
                break;
            }
            out.push(' ');
            n += 1;
            gap = false;
        }
        if n >= max {
            break;
        }
        out.push(c);
        n += 1;
    }
    if out.is_empty() {
        "unknown".into()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain_one_line_text() {
        assert_eq!(shown_name("Claude Code", NAME_MAX), "Claude Code");
        assert_eq!(shown_name("Claude Code\u{202e}", NAME_MAX), "Claude Code");
        assert_eq!(shown_name("Claude\u{200b}Code", NAME_MAX), "ClaudeCode");
        assert_eq!(shown_name("\u{2067}a\u{2069}\u{feff}b\u{e0041}", NAME_MAX), "ab");
        assert_eq!(shown_name("  evil\n<b>agent</b>\t\u{2028} x ", NAME_MAX), "evil <b>agent</b> x");
        assert_eq!(shown_name("a\u{a0}\u{3000}b", NAME_MAX), "a b");
        assert_eq!(shown_name("\u{200e}\u{0007} \n", NAME_MAX), "unknown");
        assert_eq!(shown_name("", NAME_MAX), "unknown");
        let long = "x".repeat(200);
        assert_eq!(shown_name(&long, NAME_MAX).chars().count(), NAME_MAX);
        assert_eq!(shown_name("ab cd", 3), "ab");
        assert_eq!(shown_name("ab cd", 4), "ab c");
        assert_eq!(shown_name("é名前", 2), "é名");
    }
}
