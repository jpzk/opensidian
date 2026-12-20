// SPDX-License-Identifier: GPL-3.0-or-later
// PDF export: markdown -> standalone HTML -> WebKitGTK print to PDF.
//
// This module has no Tauri dependency. The command in main.rs reads the note
// and images through vaultfs, calls `render_html` here and then prints on the
// GTK main thread with `start_print_on_main`. Remote images are fetched only
// for an explicit export, under `crate::net_allowed`, with timeouts, a byte
// cap and https/http-only redirects. The page is rendered into a temporary
// PDF and written beside the note by the command through vaultfs.

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::collections::HashMap;

pub const MAX_IMAGE_BYTES: u64 = 12 * 1024 * 1024;
const MAX_REMOTE_REDIRECTS: usize = 5;

/// Print CSS, written from our own measurements. It does not use ui/style.css
/// so the exported document is stable and independent of the app theme.
/* WebKitGTK lays out at 90dpi and writes PDF at 72pt/in: one layout CSS px
   becomes 0.8pt. The reference PDF uses 0.75pt per CSS px (96dpi), so all
   layout lengths below are the measured reference values times 15/16. */
const K: f64 = 0.9375;
const EXPORT_CSS: &str = r#"
* { box-sizing: border-box; }
html, body { margin: 0; padding: 0; }
body { font-family: Arial, Helvetica, sans-serif; font-size: 13.125px; line-height: 19.6875px; color: #000; background: #fff; }
.export-doc { padding: 30px; }
p { margin: 0 0 14.0625px; orphans: 2; widows: 2; break-inside: avoid; }
h1, h2, h3, h4, h5, h6 { color: #000; font-weight: 700; margin: 15px 0; line-height: 1.3; break-after: avoid; }
h1 { font-size: 21.234375px; margin: 0 0 12.7px; }
h2 { font-size: 19.18125px; margin: 13.2px 0 12px; }
h3 { font-size: 17.296875px; margin-top: 13.2px; }
h4 { font-size: 15.590625px; }
h5 { font-size: 14.11875px; }
h6 { font-size: 13.125px; }
hr { border: 0; height: 1.875px; background: #e4e4e4; margin: 28.125px 0; }
ul, ol { margin: 0 0 14.0625px; padding: 0 0 0 21.88125px; }
ul ul, ol ol, ul ol, ol ul { margin: 0; padding-left: 29.53125px; }
ul ul, ul ul ul { list-style-type: disc; }
li { margin: 1.875px 0; }
li::marker { color: #ababab; }
li > p { margin: 0; }
li.task-item { list-style: none; margin-left: -19.5375px; }
.task-box { display: inline-block; vertical-align: -2.34375px; width: 12.1875px; height: 12.1875px; box-sizing: border-box; border-radius: 2.8125px; margin-right: 8.2875px; position: relative; }
.task-box.unchecked { border: 0.9375px solid #ababab; }
.task-box.checked { background: #8400f7; }
.task-box.checked::after { content: ""; position: absolute; left: 3.84px; top: 1.4px; width: 3.19px; height: 6.56px; border: solid #fff; border-width: 0 1.5px 1.5px 0; transform: rotate(45deg); }
li.task-item.checked { color: #5c5c5c; text-decoration: line-through; }
blockquote { margin: 0 0 14.0625px; padding: 0 0 0 22.5px; border-left: 1.875px solid #8400f7; }
blockquote p { margin: 0 0 14.0625px; }
blockquote > :last-child { margin-bottom: 0; }
pre { margin: 13.125px 0; padding: 11.25px 15px; background: #fafafa; border-radius: 3.75px; overflow: hidden; white-space: pre; word-wrap: normal; font-family: "DejaVu Sans Mono", monospace; font-size: 11.484375px; line-height: 1.5; color: #222; }
pre code { font-family: inherit; font-size: inherit; line-height: inherit; background: transparent; padding: 0; border-radius: 0; white-space: pre; color: #222; display: block; }
code { font-family: "DejaVu Sans Mono", monospace; font-size: 11.484375px; background: #fafafa; border-radius: 3.75px; padding: 1.875px 3.28125px; color: #222; }
table { border-collapse: collapse; border-spacing: 0; width: auto; margin: 26.7px 0 0; }
table + p, table + h3, table + h4 { margin-top: 26.7px; }
table + h2 { margin-top: 0; }
th, td { border: 0.9375px solid #e4e4e4; padding: 2.45px 7.5px; line-height: 19.6875px; color: #222; vertical-align: top; }
th { font-weight: 700; }
th p, td p { margin: 0; }
tr { break-inside: avoid; }
img { max-width: 100%; height: auto; zoom: 0.9375; }
.img-alt { color: #5c5c5c; }
a { color: #7e00e6; text-decoration: underline; }
.fnref { font-size: 10.93125px; line-height: 0; vertical-align: super; }
.fnref a { color: #7e00e6; text-decoration: none; }
.footnotes { margin: 0; }
.footnote { display: flex; font-size: 11.484375px; line-height: 1.5; color: #000; margin: 0 0 3.75px 6.384375px; }
.fn-num { flex: 0 0 12.778125px; width: 12.778125px; color: #ababab; }
.fn-body { flex: 1 1 auto; min-width: 0; }
.fn-body p { margin: 0; }
.fn-back { color: #ababab; text-decoration: none; margin-left: 3.75px; }
/* Prism token colours (the app's own light palette) */
.token.comment, .token.prolog, .token.doctype, .token.cdata { color: #ababab; }
.token.punctuation { color: #5c5c5c; }
.token.namespace { opacity: .7; }
.token.property, .token.tag, .token.constant, .token.symbol, .token.deleted { color: #00bebc; }
.token.boolean, .token.number { color: #7852ed; }
.token.selector, .token.attr-name, .token.string, .token.char, .token.builtin, .token.inserted,
.token.triple-quoted-string, .token.string-interpolation { color: #08b94e; }
.token.operator, .token.entity, .token.url, .language-css .token.string, .style .token.string { color: #e83146; }
.token.atrule, .token.attr-value, .token.keyword { color: #d53883; }
.token.function, .token.class-name { color: #dfac00; }
"#;

pub const PAGE_SIZES: [(&str, &str); 5] = [
    ("A4", "iso_a4"),
    ("A3", "iso_a3"),
    ("A5", "iso_a5"),
    ("Letter", "na_letter"),
    ("Legal", "na_legal"),
];

pub fn paper_name(size: &str) -> &'static str {
    PAGE_SIZES
        .iter()
        .find(|(label, _)| label.eq_ignore_ascii_case(size))
        .map(|(_, id)| *id)
        .unwrap_or("iso_a4")
}

/// Margin presets: GTK page margin (mm) and the body padding (px) that keeps
/// the body-column offset derived from the reference. Normal gives 720px of
/// printable width on A4 (9.87mm on each side) and 32px of inner padding.
pub fn margin_setup(margin: &str) -> (&'static str, f64, u32) {
    match margin.to_ascii_lowercase().as_str() {
        "none" => ("none", 0.0, 0),
        "minimal" | "minimo" => ("minimal", 6.35, 24),
        _ => ("normal", 27.75 * 25.4 / 72.0, 32),
    }
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

/// Inline HTML allowed in an exported note: harmless formatting only.
fn safe_inline_tag(raw: &str) -> Option<String> {
    let t = raw.trim();
    if !t.starts_with('<') || !t.ends_with('>') {
        return None;
    }
    let inner = &t[1..t.len() - 1];
    let (closing, name) = match inner.strip_prefix('/') {
        Some(r) => (true, r.trim()),
        None => (false, inner.trim()),
    };
    let n = name.to_ascii_lowercase();
    let (n, br) = if n == "br" || n == "br/" || n == "br /" { ("br", true) } else { (n.as_str(), false) };
    if !matches!(n, "u" | "sup" | "sub" | "b" | "i" | "strong" | "em" | "s" | "del" | "mark" | "br") {
        return None;
    }
    if n == "br" {
        return Some("<br>".into());
    }
    if br {
        return None;
    }
    Some(if closing { format!("</{n}>") } else { format!("<{n}>") })
}

fn url_spans(s: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    while from < s.len() {
        let hit = ["https://", "http://"]
            .iter()
            .filter_map(|p| s[from..].find(p).map(|i| from + i))
            .min();
        let Some(a) = hit else { break };
        let ok_before = a == 0
            || s[..a].chars().next_back().is_some_and(|c| c.is_whitespace() || matches!(c, '(' | '*' | '_' | '~' | '"'));
        let mut b = s[a..].find(|c: char| c.is_whitespace() || c == '<').map_or(s.len(), |i| a + i);
        loop {
            let t = &s[a..b];
            match t.chars().next_back() {
                Some('?' | '!' | '.' | ',' | ':' | ';' | '*' | '_' | '~' | '\'' | '"') => b -= 1,
                Some(')') if t.matches(')').count() > t.matches('(').count() => b -= 1,
                _ => break,
            }
        }
        let scheme = if s[a..].starts_with("https://") { 8 } else { 7 };
        if ok_before && b > a + scheme {
            out.push((a, b));
            from = b;
        } else {
            from = a + scheme;
        }
    }
    out
}

fn push_text(out: &mut String, text: &str, linkify: bool, ctx: &mut RenderCtx) {
    if !linkify {
        out.push_str(&esc(text));
        return;
    }
    let mut at = 0;
    for (a, b) in url_spans(text) {
        out.push_str(&esc(&text[at..a]));
        let u = esc(&text[a..b]);
        let style = ctx.link_mark(Some(text[a..b].to_string()), None, None);
        out.push_str(&format!("<a href=\"{u}\"{style}>{u}</a>"));
        at = b;
    }
    out.push_str(&esc(&text[at..]));
}

/// One clickable region of the document. Mark indexes are colours of an
/// almost transparent background box painted on the element (rgb(1, g, b) at
/// alpha 0.004); `pdflinks` finds the box on each printed page and writes a
/// real PDF link annotation over it. `uri` opens an address, `to` jumps to
/// another mark (footnote references and their back links).
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub uri: Option<String>,
    pub to: Option<usize>,
}

pub struct Rendered {
    pub html: String,
    pub marks: Vec<Mark>,
}

struct RenderCtx<'a> {
    img: &'a mut dyn FnMut(&str) -> Option<String>,
    refs: HashMap<String, usize>,
    order: Vec<String>,
    defs: HashMap<String, String>,
    marks: Vec<Mark>,
    ids: HashMap<String, usize>,
    pending: Vec<(usize, String)>,
}

impl<'a> RenderCtx<'a> {
    fn style_for(&self, i: usize) -> String {
        format!(" style=\"background-color:rgba(1,{},{},0.004)\"", i >> 8, i & 255)
    }

    /// A link mark: an external address, or a jump to the element `target`.
    fn link_mark(&mut self, uri: Option<String>, target: Option<String>, id: Option<String>) -> String {
        let i = self.marks.len();
        self.marks.push(Mark { uri, to: None });
        if let Some(t) = target {
            self.pending.push((i, t));
        }
        if let Some(id) = id {
            self.ids.insert(id, i);
        }
        self.style_for(i)
    }

    /// A jump destination: marked so `pdflinks` knows where it lands.
    fn target_mark(&mut self, id: &str) -> String {
        let i = self.marks.len();
        self.marks.push(Mark { uri: None, to: None });
        self.ids.insert(id.to_string(), i);
        self.style_for(i)
    }
}

fn render_events(evs: &[Event], ctx: &mut RenderCtx) -> String {
    let mut out = String::new();
    let mut in_link = false;
    let mut li_stack: Vec<Option<usize>> = Vec::new();
    let mut list_stack: Vec<bool> = Vec::new();
    let mut tables: Vec<(Vec<Alignment>, usize, bool)> = Vec::new();
    let mut code_block: Option<String> = None;
    let mut i = 0;
    while i < evs.len() {
        match &evs[i] {
            Event::Start(tag) => match tag {
                Tag::Paragraph => out.push_str("<p>"),
                Tag::Heading { level, .. } => {
                    let lv = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    out.push_str(&format!("<h{lv}>"));
                }
                Tag::BlockQuote(_) => out.push_str("<blockquote>"),
                Tag::CodeBlock(kind) => {
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or("").to_ascii_lowercase(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    code_block = Some(lang.clone());
                    if lang.is_empty() {
                        out.push_str("<pre><code>");
                    } else {
                        let l = esc(&lang);
                        out.push_str(&format!("<pre class=\"language-{l}\"><code class=\"language-{l}\">"));
                    }
                }
                Tag::HtmlBlock => {}
                Tag::List(start) => {
                    list_stack.push(start.is_some());
                    match start {
                        Some(n) if *n != 1 => out.push_str(&format!("<ol start=\"{n}\">")),
                        Some(_) => out.push_str("<ol>"),
                        None => out.push_str("<ul>"),
                    }
                }
                Tag::Item => {
                    li_stack.push(Some(out.len()));
                    out.push_str("<li>");
                }
                Tag::FootnoteDefinition(label) => {
                    // find the matching End(FootnoteDefinition); definitions do not nest
                    let mut depth = 1usize;
                    let mut j = i + 1;
                    while j < evs.len() {
                        match &evs[j] {
                            Event::Start(Tag::FootnoteDefinition(_)) => depth += 1,
                            Event::End(TagEnd::FootnoteDefinition) => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                    let inner = render_events(&evs[i + 1..j.min(evs.len())], ctx);
                    ctx.defs.insert(label.to_string(), inner);
                    i = j + 1;
                    continue;
                }
                Tag::Table(aligns) => {
                    tables.push((aligns.clone(), 0, false));
                    out.push_str("<table>");
                }
                Tag::TableHead => {
                    if let Some(t) = tables.last_mut() {
                        t.2 = true;
                        t.1 = 0;
                    }
                    out.push_str("<thead>");
                }
                Tag::TableRow => {
                    if let Some(t) = tables.last_mut() {
                        t.1 = 0;
                    }
                    out.push_str("<tr>");
                }
                Tag::TableCell => {
                    let (is_head, align) = tables
                        .last()
                        .map(|(a, col, head)| (*head, a.get(*col).copied().unwrap_or(Alignment::None)))
                        .unwrap_or((false, Alignment::None));
                    let tag = if is_head { "th" } else { "td" };
                    let style = match align {
                        Alignment::Left => " style=\"text-align:left\"",
                        Alignment::Center => " style=\"text-align:center\"",
                        Alignment::Right => " style=\"text-align:right\"",
                        Alignment::None => "",
                    };
                    out.push_str(&format!("<{tag}{style}>"));
                    if let Some(t) = tables.last_mut() {
                        t.1 += 1;
                    }
                }
                Tag::Emphasis => out.push_str("<em>"),
                Tag::Strong => out.push_str("<strong>"),
                Tag::Strikethrough => out.push_str("<del>"),
                Tag::Superscript => out.push_str("<sup>"),
                Tag::Subscript => out.push_str("<sub>"),
                Tag::Link { dest_url, .. } => {
                    in_link = true;
                    let href = dest_url.as_ref();
                    let style = match href.strip_prefix('#') {
                        Some(target) => ctx.link_mark(None, Some(target.to_string()), None),
                        None => ctx.link_mark(Some(href.to_string()), None, None),
                    };
                    out.push_str(&format!("<a href=\"{}\"{}>", esc(href), style));
                }
                Tag::Image { dest_url, .. } => {
                    // image alt text arrives as Text until End(Image)
                    let mut alt = String::new();
                    let mut j = i + 1;
                    while j < evs.len() {
                        match &evs[j] {
                            Event::End(TagEnd::Image) => break,
                            Event::Text(t) | Event::Code(t) => alt.push_str(t),
                            _ => {}
                        }
                        j += 1;
                    }
                    let src = (ctx.img)(dest_url);
                    match src {
                        Some(u) => out.push_str(&format!("<img src=\"{}\" alt=\"{}\">", esc(&u), esc(&alt))),
                        None => out.push_str(&format!("<span class=\"img-alt\">{}</span>", esc(&alt))),
                    }
                    i = j + 1;
                    continue;
                }
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::Paragraph => out.push_str("</p>"),
                TagEnd::Heading(level) => {
                    let lv = match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    };
                    out.push_str(&format!("</h{lv}>"));
                }
                TagEnd::BlockQuote(_) => out.push_str("</blockquote>"),
                TagEnd::CodeBlock => {
                    out.push_str("</code></pre>");
                    code_block = None;
                }
                TagEnd::HtmlBlock => {}
                TagEnd::List(_) => {
                    let ordered = list_stack.pop().unwrap_or(false);
                    out.push_str(if ordered { "</ol>" } else { "</ul>" });
                }
                TagEnd::Item => {
                    out.push_str("</li>");
                    li_stack.pop();
                }
                TagEnd::FootnoteDefinition => {}
                TagEnd::Table => {
                    tables.pop();
                    out.push_str("</table>");
                }
                TagEnd::TableHead => {
                    if let Some(t) = tables.last_mut() {
                        t.2 = false;
                    }
                    out.push_str("</thead>");
                }
                TagEnd::TableRow => out.push_str("</tr>"),
                TagEnd::TableCell => {
                    let head = tables.last().map(|t| t.2).unwrap_or(false);
                    out.push_str(if head { "</th>" } else { "</td>" });
                }
                TagEnd::Emphasis => out.push_str("</em>"),
                TagEnd::Strong => out.push_str("</strong>"),
                TagEnd::Strikethrough => out.push_str("</del>"),
                TagEnd::Superscript => out.push_str("</sup>"),
                TagEnd::Subscript => out.push_str("</sub>"),
                TagEnd::Link => {
                    in_link = false;
                    out.push_str("</a>");
                }
                TagEnd::Image => {}
                _ => {}
            },
            Event::Text(t) => {
                if let Some(lang) = code_block.as_ref() {
                    let _ = lang;
                    out.push_str(&esc(t));
                } else {
                    push_text(&mut out, t, !in_link, ctx);
                }
            }
            Event::Code(t) => out.push_str(&format!("<code>{}</code>", esc(t))),
            Event::Html(t) | Event::InlineHtml(t) => match safe_inline_tag(t) {
                Some(tag) => out.push_str(&tag),
                None => out.push_str(&esc(t)),
            },
            Event::FootnoteReference(label) => {
                let n = match ctx.refs.get(label.as_ref()) {
                    Some(n) => *n,
                    None => {
                        let n = ctx.order.len() + 1;
                        ctx.refs.insert(label.to_string(), n);
                        ctx.order.push(label.to_string());
                        n
                    }
                };
                let style = ctx.link_mark(None, Some(format!("fn-{n}")), Some(format!("fnref-{n}")));
                out.push_str(&format!(
                    "<sup class=\"fnref\"><a href=\"#fn-{n}\" id=\"fnref-{n}\"{style}>[{n}]</a></sup>"
                ));
            }
            Event::SoftBreak => out.push('\n'),
            Event::HardBreak => out.push_str("<br>"),
            Event::Rule => out.push_str("<hr>"),
            Event::TaskListMarker(checked) => {
                if let Some(slot) = li_stack.last_mut() {
                    if let Some(p) = slot.take() {
                        if out[p..].starts_with("<li>") {
                            let rest = out.split_off(p + 4);
                            out.truncate(p);
                            if *checked {
                                out.push_str("<li class=\"task-item checked\"><span class=\"task-box checked\"></span>");
                            } else {
                                out.push_str("<li class=\"task-item\"><span class=\"task-box unchecked\"></span>");
                            }
                            out.push_str(&rest);
                        }
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    let _ = li_stack;
    out
}

fn is_indented_ordered(line: &str) -> bool {
    let s = line.trim_end_matches(['\n', '\r']);
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i] == b' ' {
        i += 1;
    }
    if i != 3 {
        return false;
    }
    let mut j = i;
    while j < b.len() && b[j].is_ascii_digit() {
        j += 1;
    }
    j > i && (s[j..].starts_with(". ") || s[j..].starts_with(") "))
}

/// pulldown-cmark follows CommonMark and does not let an ordered sublist that
/// starts at a number other than 1 interrupt the item paragraph (`2. ...` then
/// a 3-space `3. ...`). Obsidian renders that indented line as a nested item,
/// so give the parser a blank line before the first such line in a run.
fn normalize_nested_ordered(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut fence = false;
    let mut prev_blank = true;
    let mut prev_indented = false;
    for line in src.split_inclusive('\n') {
        let t = line.trim_start_matches(' ');
        let is_fence = t.starts_with("```") || t.starts_with("~~~");
        let ind = is_indented_ordered(line);
        if !fence && !prev_blank && ind && !prev_indented {
            out.push('\n');
        }
        out.push_str(line);
        if is_fence {
            fence = !fence;
        }
        prev_blank = line.trim().is_empty();
        prev_indented = ind;
    }
    out
}

/// Render only the document body HTML (without <html>/<style>/scripts), with
/// the link marks that `pdflinks` turns into PDF annotations.
pub fn render_body(content: &str, include_title: bool, title: &str, img: &mut dyn FnMut(&str) -> Option<String>) -> (String, Vec<Mark>) {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_FOOTNOTES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS);
    let norm = normalize_nested_ordered(content);
    let evs: Vec<Event> = Parser::new_ext(&norm, opts).collect();
    let mut ctx = RenderCtx {
        img,
        refs: HashMap::new(),
        order: Vec::new(),
        defs: HashMap::new(),
        marks: Vec::new(),
        ids: HashMap::new(),
        pending: Vec::new(),
    };
    let mut body = String::new();
    if include_title {
        body.push_str(&format!("<h1>{}</h1>", esc(title)));
    }
    body.push_str(&render_events(&evs, &mut ctx));
    if !ctx.order.is_empty() {
        body.push_str("<div class=\"footnotes\"><hr>");
        let order = ctx.order.clone();
        for label in order {
            let n = *ctx.refs.get(&label).unwrap_or(&1);
            let def = ctx.defs.remove(&label).unwrap_or_default();
            let back_style = ctx.link_mark(None, Some(format!("fnref-{n}")), None);
            let back = format!("<a class=\"fn-back\" href=\"#fnref-{n}\"{back_style}>&#8617;&#65038;</a>");
            let def = if def.starts_with("<p>") && def.ends_with("</p>") && def.matches("<p>").count() == 1 {
                format!("{}{}</p>", &def[..def.len() - 4], back)
            } else {
                format!("{def}{back}")
            };
            let style = ctx.target_mark(&format!("fn-{n}"));
            body.push_str(&format!(
                "<div class=\"footnote\" id=\"fn-{n}\"{style}><span class=\"fn-num\">{n}</span><span class=\"fn-body\">{def}</span></div>"
            ));
        }
        body.push_str("</div>");
    }
    let mut marks = ctx.marks;
    for (i, target) in &ctx.pending {
        if let Some(&to) = ctx.ids.get(target) {
            if to != *i {
                marks[*i].to = Some(to);
            }
        }
    }
    (body, marks)
}

/// Full standalone HTML for the print webview, with its link marks.
pub fn render_html(content: &str, title: &str, include_title: bool, scale: u32, body_pad: u32, img: &mut dyn FnMut(&str) -> Option<String>) -> Rendered {
    let (body, marks) = render_body(content, include_title, title, img);
    let scale = scale.clamp(10, 200);
    let zoom_css = if scale != 100 {
        format!(".export-doc {{ zoom: {:.2}; }}", scale as f64 / 100.0)
    } else {
        String::new()
    };
    // The right padding is 3 layout px smaller so the inline-code line breaks
    // match the reference despite WebKit's slightly wider inline-code run.
    let pad = body_pad as f64 * K;
    let pad_right = (pad - 3.0).max(0.0);
    let pad_css = format!(".export-doc {{ padding: {pad:.4}px {pad_right:.4}px {pad:.4}px {pad:.4}px; }}");
    let prism = include_str!("../../ui/vendor/prism/prism.js");
    let prism_comp = include_str!("../../ui/vendor/prism/prism-components.js");
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title><style>{}{}{}</style></head><body><div class=\"export-doc\">{}</div><script>window.Prism = {{ manual: true }};</script><script>{}</script><script>{}</script><script>(function(){{document.querySelectorAll('pre > code').forEach(function(c){{var m=/(?:^|\\s)language-([\\w-]+)/.exec(c.className);if(!m)return;var l=m[1].toLowerCase();var g=Prism.languages[l];if(!g)return;try{{c.innerHTML=Prism.highlight(c.textContent,g,l);}}catch(e){{}}}});}})();</script></body></html>",
        esc(title),
        EXPORT_CSS,
        pad_css,
        zoom_css,
        body,
        prism,
        prism_comp
    );
    Rendered { html, marks }
}

/// Sniff an image MIME type from bytes, then the URL extension.
pub fn image_mime(bytes: &[u8], url: &str) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.windows(5).any(|w| w.eq_ignore_ascii_case(b"<svg")) {
        "image/svg+xml"
    } else {
        let u = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
        if u.ends_with(".jpg") || u.ends_with(".jpeg") {
            "image/jpeg"
        } else if u.ends_with(".gif") {
            "image/gif"
        } else if u.ends_with(".webp") {
            "image/webp"
        } else if u.ends_with(".svg") {
            "image/svg+xml"
        } else {
            "image/png"
        }
    }
}

/// Fetch a remote image for an explicit PDF export. Linux/libsoup 3 only.
/// Egress: only http/https, no URL credentials, redirects checked per hop,
/// timeout per I/O, whole-request deadline, byte cap while reading.
#[cfg(target_os = "linux")]
pub fn fetch_remote(url: &str, cap: u64) -> Result<Vec<u8>, String> {
    use std::time::{Duration, Instant};
    use soup::glib::translate::IntoGlib;
    use soup::prelude::*;
    crate::net_allowed("PDF export image")?;
    let check = |u: &str| -> Result<url::Url, String> {
        let p = url::Url::parse(u).map_err(|_| format!("PDF image: not a URL: {u:?}"))?;
        if !matches!(p.scheme(), "http" | "https") {
            return Err(format!("PDF image: refused non-http(s) URL {u}"));
        }
        if !p.username().is_empty() || p.password().is_some() {
            return Err("PDF image: refused credentials in URL".into());
        }
        if p.host_str().is_none() {
            return Err("PDF image: refused URL without host".into());
        }
        Ok(p)
    };
    let mut cur = check(url)?;
    let sess = soup::Session::new();
    sess.set_timeout(15);
    sess.set_idle_timeout(15);
    sess.set_user_agent(concat!("opensidian/", env!("CARGO_PKG_VERSION"), " pdf-export"));
    let deadline = Instant::now() + Duration::from_secs(30);
    for _ in 0..=MAX_REMOTE_REDIRECTS {
        let msg = soup::Message::new("GET", cur.as_str()).map_err(|_| format!("PDF image: bad request URL {cur}"))?;
        msg.set_flags(soup::MessageFlags::NO_REDIRECT);
        let stream = sess
            .send(&msg, soup::gio::Cancellable::NONE)
            .map_err(|e| format!("PDF image: {} — {e}", cur.host_str().unwrap_or("?")))?;
        let code = msg.status().into_glib() as u32;
        if (300..400).contains(&code) && code != 304 {
            let loc = msg.response_headers().and_then(|h| h.one("Location")).map(|s| s.to_string());
            let _ = stream.close(soup::gio::Cancellable::NONE);
            let loc = loc.ok_or_else(|| format!("PDF image: HTTP {code} without Location"))?;
            cur = check(&cur.join(&loc).map_err(|_| "PDF image: bad redirect".to_string())?.to_string())?;
            continue;
        }
        if code != 200 {
            let _ = stream.close(soup::gio::Cancellable::NONE);
            return Err(format!("PDF image: HTTP {code} from {}", cur.host_str().unwrap_or("?")));
        }
        let declared = msg.response_headers().map(|h| h.content_length()).unwrap_or(0);
        if declared > 0 && declared as u64 > cap {
            let _ = stream.close(soup::gio::Cancellable::NONE);
            return Err(format!("PDF image: over the {cap}-byte cap"));
        }
        let mut out = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if Instant::now() > deadline {
                return Err("PDF image: timed out".into());
            }
            let n = stream.read(&mut buf[..], soup::gio::Cancellable::NONE).map_err(|e| format!("PDF image: read: {e}"))?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
            if out.len() as u64 > cap {
                let _ = stream.close(soup::gio::Cancellable::NONE);
                return Err(format!("PDF image: larger than the {cap}-byte cap"));
            }
        }
        return Ok(out);
    }
    Err("PDF image: too many redirects".into())
}

#[cfg(not(target_os = "linux"))]
pub fn fetch_remote(_url: &str, _cap: u64) -> Result<Vec<u8>, String> {
    Err("PDF image: remote images are only fetched on Linux".into())
}

/// Find the name of GTK's file print backend ("Print to File" / "Stampa su
/// file" depending on locale) by enumerating printers on the GTK main thread.
#[cfg(target_os = "linux")]
fn file_printer_name() -> Result<String, String> {
    static FOUND: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    *FOUND.lock().unwrap() = None;
    unsafe {
        extern "C" fn cb(p: *mut std::ffi::c_void, _d: gtk::glib::ffi::gpointer) -> i32 {
            extern "C" {
                fn gtk_printer_get_name(p: *mut std::ffi::c_void) -> *const std::os::raw::c_char;
                fn gtk_printer_get_backend(p: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
                fn g_type_name_from_instance(i: *mut std::ffi::c_void) -> *const std::os::raw::c_char;
            }
            let (n, t) = unsafe {
                let n = std::ffi::CStr::from_ptr(gtk_printer_get_name(p));
                let b = gtk_printer_get_backend(p);
                let t = std::ffi::CStr::from_ptr(g_type_name_from_instance(b));
                (n.to_string_lossy().into_owned(), t.to_string_lossy().into_owned())
            };
            if t == "GtkPrintBackendFile" {
                *FOUND.lock().unwrap() = Some(n);
            }
            0
        }
        extern "C" {
            fn gtk_enumerate_printers(
                cb: extern "C" fn(*mut std::ffi::c_void, gtk::glib::ffi::gpointer) -> i32,
                d: gtk::glib::ffi::gpointer,
                destroy: Option<extern "C" fn(gtk::glib::ffi::gpointer)>,
                wait: i32,
            );
        }
        gtk_enumerate_printers(cb, std::ptr::null_mut(), None, 1);
    }
    FOUND.lock().unwrap().clone().ok_or_else(|| "PDF export: no file print backend".to_string())
}

/// Start a WebKit print job to `out_pdf`. Must be called on the GTK main
/// thread (Tauri's `run_on_main_thread`). `done` is called once with the
/// result; the hidden webview is destroyed afterwards.
#[cfg(target_os = "linux")]
pub fn start_print_on_main(
    html: String,
    out_pdf: std::path::PathBuf,
    paper: &'static str,
    landscape: bool,
    margin_mm: f64,
    done: Box<dyn FnOnce(Result<(), String>)>,
) {
    use gtk::prelude::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use webkit2gtk::{PrintOperationExt, WebViewExt};

    let done_slot: Rc<RefCell<Option<Box<dyn FnOnce(Result<(), String>)>>>> = Rc::new(RefCell::new(Some(done)));
    let finish = {
        let done_slot = done_slot.clone();
        move |res: Result<(), String>| {
            if let Some(cb) = done_slot.borrow_mut().take() {
                cb(res);
            }
        }
    };

    let printer = match file_printer_name() {
        Ok(p) => p,
        Err(e) => {
            finish(Err(e));
            return;
        }
    };
    let out_uri = match url::Url::from_file_path(&out_pdf) {
        Ok(u) => u.to_string(),
        Err(_) => {
            finish(Err("PDF export: bad output path".into()));
            return;
        }
    };

    let win = gtk::Window::new(gtk::WindowType::Toplevel);
    win.set_decorated(false);
    win.set_default_size(794, 1123);
    let wv = webkit2gtk::WebView::new();
    win.add(&wv);
    win.show_all();
    win.set_visible(false);

    let loaded = Rc::new(RefCell::new(false));
    let hold: Rc<RefCell<Option<(gtk::Window, webkit2gtk::PrintOperation)>>> = Rc::new(RefCell::new(None));
    let finished_once = Rc::new(RefCell::new(false));
    let timeout_win = win.clone();
    let timeout_done = done_slot.clone();
    let timeout_flag = finished_once.clone();
    gtk::glib::timeout_add_seconds_local_once(25, move || {
        if let Some(cb) = timeout_done.borrow_mut().take() {
            timeout_flag.replace(true);
            timeout_win.close();
            cb(Err("PDF export: timed out while printing".into()));
        }
    });

    {
        let wv_conn = wv.clone();
        let loaded = loaded.clone();
        let hold = hold.clone();
        let done_slot = done_slot.clone();
        let finished_once = finished_once.clone();
        let printer = printer.clone();
        let out_uri = out_uri.clone();
        let win_conn = win.clone();
        wv.connect_load_changed(move |_wv, ev| {
            use webkit2gtk::LoadEvent;
            if ev != LoadEvent::Finished || loaded.replace(true) {
                return;
            }
            let wv2 = wv_conn.clone();
            let hold = hold.clone();
            let done_slot = done_slot.clone();
            let finished_once = finished_once.clone();
            let printer = printer.clone();
            let out_uri = out_uri.clone();
            let win2 = win_conn.clone();
            gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(250), move || {
                let op = webkit2gtk::PrintOperation::new(&wv2);
                let ps = gtk::PrintSettings::new();
                ps.set("output-format", Some("pdf"));
                ps.set("printer", Some(printer.as_str()));
                ps.set("output-uri", Some(out_uri.as_str()));
                if landscape {
                    ps.set("orientation", Some("landscape"));
                }
                op.set_print_settings(&ps);
                let setup = gtk::PageSetup::new();
                let psize = if paper == "iso_a4" {
                    // Match the reference page box exactly (595.92 x 842.88 pt).
                    gtk::PaperSize::new_custom("opensidian-a4", "A4", 595.92, 842.88, gtk::Unit::Points)
                } else {
                    gtk::PaperSize::new(Some(paper))
                };
                setup.set_paper_size(&psize);
                if landscape {
                    setup.set_orientation(gtk::PageOrientation::Landscape);
                } else {
                    setup.set_orientation(gtk::PageOrientation::Portrait);
                }
                setup.set_top_margin(margin_mm, gtk::Unit::Mm);
                setup.set_bottom_margin(margin_mm, gtk::Unit::Mm);
                setup.set_left_margin(margin_mm, gtk::Unit::Mm);
                setup.set_right_margin(margin_mm, gtk::Unit::Mm);
                op.set_page_setup(&setup);
                {
                    let done_slot = done_slot.clone();
                    let finished_once = finished_once.clone();
                    let win = win2.clone();
                    let hold = hold.clone();
                    op.connect_finished(move |_| {
                        if !finished_once.replace(true) {
                            win.close();
                            let _ = hold.borrow_mut().take();
                            if let Some(cb) = done_slot.borrow_mut().take() {
                                cb(Ok(()));
                            }
                        }
                    });
                }
                {
                    let done_slot = done_slot.clone();
                    let finished_once = finished_once.clone();
                    let win = win2.clone();
                    let hold = hold.clone();
                    op.connect_failed(move |_, e| {
                        if !finished_once.replace(true) {
                            win.close();
                            let _ = hold.borrow_mut().take();
                            if let Some(cb) = done_slot.borrow_mut().take() {
                                cb(Err(format!("PDF export: print failed: {e}")));
                            }
                        }
                    });
                }
                *hold.borrow_mut() = Some((win2, op.clone()));
                op.print();
            });
        });
    }
    {
        let done_slot = done_slot.clone();
        let finished_once = finished_once.clone();
        let win = win.clone();
        wv.connect_load_failed(move |_, _ev, _uri, err| {
            if !finished_once.replace(true) {
                win.close();
                if let Some(cb) = done_slot.borrow_mut().take() {
                    cb(Err(format!("PDF export: webview load failed: {err}")));
                }
            }
            false
        });
    }
    wv.load_html(&html, None);
}

#[cfg(not(target_os = "linux"))]
pub fn start_print_on_main(
    _html: String,
    _out_pdf: std::path::PathBuf,
    _paper: &'static str,
    _landscape: bool,
    _margin_mm: f64,
    done: Box<dyn FnOnce(Result<(), String>)>,
) {
    done(Err("PDF export is not available on this platform".into()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_body_handles_markdown_features() {
        let md = "# T\n\n- [x] done\n- [ ] todo\n\n| A | B |\n|:-|-:|\n| 1 | 2 |\n\n```python\nprint(\"x\")\n```\n\nnote[^a]\n\n[^a]: foot text\n\n<u>u</u> <script>alert(1)</script>";
        let mut img = |_u: &str| None::<String>;
        let (h, marks) = render_body(md, false, "T", &mut img);
        assert!(h.contains("<ul>") && h.contains("</ul>"), "{h}");
        assert!(h.contains("task-item checked") && h.contains("task-item\"><span class=\"task-box unchecked\""), "{h}");
        assert!(h.contains("<table>") && h.contains("<th style=\"text-align:left\">A</th>"), "{h}");
        assert!(h.contains("<pre class=\"language-python\"><code class=\"language-python\">print"), "{h}");
        assert!(h.contains("<sup class=\"fnref\"><a href=\"#fn-1\" id=\"fnref-1\" style=\"background-color:rgba(1,0,0,0.004)\">[1]</a></sup>"), "{h}");
        assert!(h.contains("class=\"footnote\" id=\"fn-1\" style=\"background-color:rgba(1,0,2,0.004)\">"), "{h}");
        assert!(h.contains("<a class=\"fn-back\" href=\"#fnref-1\" style=\"background-color:rgba(1,0,1,0.004)\">"), "{h}");
        assert!(h.contains("footnotes") && h.contains("foot text") && h.contains("&#8617;"), "{h}");
        assert!(h.contains("<u>u</u>"), "{h}");
        assert!(!h.contains("<script>"), "{h}");
        assert!(h.contains("&lt;script&gt;"), "{h}");
        assert_eq!(marks.len(), 3, "ref link, back link, footnote target: {marks:?}");
        assert_eq!(marks[0], Mark { uri: None, to: Some(2) }, "ref jumps to the footnote target");
        assert_eq!(marks[1], Mark { uri: None, to: Some(0) }, "back link jumps to the ref");
        assert_eq!(marks[2], Mark { uri: None, to: None }, "target box");
    }

    #[test]
    fn title_switch_and_image_callback() {
        let mut img = |u: &str| (u == "pic.png").then(|| "data:image/png;base64,AA==".to_string());
        let (h, _) = render_body("hello ![alt](pic.png)", true, "My Note", &mut img);
        assert!(h.starts_with("<h1>My Note</h1><p>hello <img src=\"data:image/png;base64,AA==\" alt=\"alt\">"), "{h}");
        let (h, _) = render_body("hello ![alt](missing.png)", false, "My Note", &mut img);
        assert!(!h.contains("<h1>"), "{h}");
        assert!(h.contains("<span class=\"img-alt\">alt</span>"), "{h}");
    }

    #[test]
    fn bare_urls_are_links_but_not_in_links_or_code() {
        let mut img = |_u: &str| None::<String>;
        let (h, marks) = render_body("see https://example.com. and `https://code.example` and [x](https://dest.example)", false, "t", &mut img);
        assert_eq!(h.matches("<a href=").count(), 2, "{h}");
        assert!(h.contains("<a href=\"https://example.com\" style=\"background-color:rgba(1,0,0,0.004)\">https://example.com</a>."), "{h}");
        assert!(h.contains("<code>https://code.example</code>"), "{h}");
        assert_eq!(marks.len(), 2, "{marks:?}");
        assert_eq!(marks[0].uri.as_deref(), Some("https://example.com"));
        assert_eq!(marks[1].uri.as_deref(), Some("https://dest.example"));
        assert_eq!(marks[0].to, None);
    }

    #[test]
    fn paper_margins_and_html_are_correct() {
        assert_eq!(paper_name("a4"), "iso_a4");
        assert_eq!(paper_name("Letter"), "na_letter");
        assert_eq!(paper_name("nope"), "iso_a4");
        assert_eq!(margin_setup("Normal"), ("normal", 27.75 * 25.4 / 72.0, 32));
        assert_eq!(margin_setup("none"), ("none", 0.0, 0));
        let mut img = |_u: &str| None::<String>;
        let r = render_html("x", "Titolo", true, 80, 32, &mut img);
        assert!(r.html.contains("<title>Titolo</title>"));
        assert!(r.html.contains(".export-doc { zoom: 0.80; }"));
        assert!(r.html.contains("Prism.highlight"));
        assert!(r.marks.is_empty());
    }

    #[test]
    fn nested_ordered_sublist_is_indented_not_inline() {
        let mut img = |_u: &str| None::<String>;
        let (h, _) = render_body("1. Uno\n2. Due\n   3. Tre\n   4. Quattro\n5. Cinque", false, "t", &mut img);
        assert!(h.contains("Due"), "{h}");
        assert!(h.contains("<ol start=\"3\"><li>Tre</li><li>Quattro</li></ol></li>"), "{h}");
        assert!(h.contains("Cinque"), "{h}");
        assert!(!h.contains("Due\n3. Tre"), "{h}");
    }
}
