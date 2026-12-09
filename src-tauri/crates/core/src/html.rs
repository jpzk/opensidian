// SPDX-License-Identifier: GPL-3.0-or-later
//! HTML helpers shared by every renderer (desktop reading view, callouts, web).

/// html-escape for text content and attribute values (H1 fix)
pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    #[test]
    fn escapes_the_four_html_specials() {
        assert_eq!(super::esc(r#"<a href="x">&</a>"#), "&lt;a href=&quot;x&quot;&gt;&amp;&lt;/a&gt;");
        assert_eq!(super::esc("plain 'text'"), "plain 'text'");
    }
}
