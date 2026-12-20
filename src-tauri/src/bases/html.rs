// SPDX-License-Identifier: GPL-3.0-or-later
/* bases/html.rs — html() values (BASES-FMT-22, §3 D-2). This iteration only
   provides the visible text of a fragment for cell text; the deny-by-default
   sanitiser lands with ledger item 10. */

/// Visible text of an HTML fragment: tags dropped, the five basic entities
/// decoded. Linear, no recursion.
pub fn text_of(h: &str) -> String {
    let mut out = String::with_capacity(h.len());
    let mut in_tag = false;
    for ch in h.chars() {
        match (in_tag, ch) {
            (false, '<') => in_tag = true,
            (true, '>') => in_tag = false,
            (false, c) => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}
