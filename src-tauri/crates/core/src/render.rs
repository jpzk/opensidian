//! The markdown renderer (reading view + live-preview blocks), moved verbatim from
//! src-tauri/src/main.rs (goal wasm item 5). Pure: pulldown-cmark over a string plus
//! the index's note/image name lists. The only host-specific part is how a resolved
//! media embed becomes an element (desktop mints `opensidian-img:` URLs and honours
//! its security toggles; web will mint OPFS blob URLs), so that is the `Embeds` trait
//! every front end implements — the renderer itself is shared byte-for-byte.

use crate::callout;
use crate::html::esc;
use crate::links::{link_parts, resolve, tag_spans, IMG_EXTS};
use pulldown_cmark::{html, Event, LinkType, Options, Parser, Tag, TagEnd};

/// the front end's half of a media embed: given the target as written in the note
/// (and the index's image list to resolve it against), the html for ONE embed.
/// Desktop: main.rs image_html / pdf_html / audio_html.
pub trait Embeds {
    /// `![[pic.png]]` / `![](pic.png)` (also the dispatcher for pdf/audio `![](…)` forms)
    fn image(&self, imgs: &[String], target: &str, alt: &str) -> String;
    /// `![[f.pdf#page=3]]`; `frag` is the part after '#'
    fn pdf(&self, imgs: &[String], target: &str, frag: &str, alt: &str) -> String;
    /// `![[x.webm]]`
    fn audio(&self, target: &str, alt: &str) -> String;
}

/// pdfembed: the one extension PDFs are recognised by (src-tauri pdf::PDF_EXT re-exports it)
pub const PDF_EXT: &str = "pdf";

/// #116 audio embeds: the extensions `![[x.webm]]` / `![](x.mp3)` play as an <audio> player
/// (stock's audio set; ui/editor.js Ed.AUDIO_EXTS is the same list)
pub const AUDIO_EXTS: [&str; 7] = ["mp3", "webm", "wav", "m4a", "ogg", "3gp", "flac"];

/// #116: is this embed target an audio file (`![[Recording 20261115.webm]]`)?
pub fn is_audio_target(target: &str) -> bool {
    target
        .rsplit_once('.')
        .is_some_and(|(s, e)| !s.is_empty() && AUDIO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

/// is this wikilink target an image embed (`![[pic.png]]`) rather than a NOTE
/// embed (`![[Second Note]]`, out of scope — requirements.md:410)?
pub fn is_img_target(target: &str) -> bool {
    target
        .rsplit_once('.')
        .is_some_and(|(_, e)| IMG_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

/// pdfembed: is this embed target a PDF (`![[f.pdf]]`, `![](f.pdf)`)? Same
/// extension test as `is_img_target`, one other allowlist.
pub fn is_pdf_target(target: &str) -> bool {
    target
        .rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case(PDF_EXT))
}

/// R10.1 link label: alias wins; `[[#H]]` shows "H"; otherwise the raw target
/// (LP keeps the '#', reading view joins with " > " like Obsidian)
fn link_label(note: &str, anchor: &str, alias: &str, reading: bool) -> String {
    if !alias.is_empty() {
        alias.to_string()
    } else if note.is_empty() {
        anchor.trim_start_matches('#').to_string()
    } else if reading {
        format!("{note}{}", anchor.replace('#', " > "))
    } else {
        format!("{note}{anchor}")
    }
}

/// scan coalesced text for [[wikilinks]], emitting escaped anchors (H1 fix).
/// data-note = note part (empty = same note), data-anchor = heading text or
/// ^blockid (no leading '#') so the frontend can scroll after navigating.
fn linkify(host: &dyn Embeds, buf: &str, notes: &[String], imgs: &[String], reading: bool, urls: bool, evs: &mut Vec<Event>) {
    let mut rest = buf;
    while let Some(i) = rest.find("[[") {
        let Some(j) = rest[i + 2..].find("]]") else { break };
        let l = &rest[i + 2..i + 2 + j];
        let (note, anchor, alias) = link_parts(l);
        // R29.1 `![[pic.png]]`: the bang belongs to the embed, so it must not
        // be emitted as text. Only IMAGE extensions take this branch — a note
        // embed `![[Second Note]]` stays the link it is today (req 410).
        if i > 0 && rest.as_bytes()[i - 1] == b'!' && anchor.is_empty() && is_img_target(note) {
            tagify_urls(&rest[..i - 1], urls, evs);
            let alt = if alias.is_empty() { note } else { alias };
            evs.push(Event::Html(host.image(imgs, note, alt).into()));
            rest = &rest[i + 2 + j + 2..];
            continue;
        }
        // pdfembed `![[f.pdf]]`, `![[f.pdf#page=3]]`, `![[f.pdf#height=400|a]]`:
        // unlike an image the anchor is allowed — it IS the page/height.
        if i > 0 && rest.as_bytes()[i - 1] == b'!' && is_pdf_target(note) {
            tagify_urls(&rest[..i - 1], urls, evs);
            let alt = if alias.is_empty() { note } else { alias };
            evs.push(Event::Html(host.pdf(imgs, note, anchor, alt).into()));
            rest = &rest[i + 2 + j + 2..];
            continue;
        }
        // #116 `![[Recording 20261115.webm]]`: an audio player (no anchor form), ui/editor.js fills it
        if i > 0 && rest.as_bytes()[i - 1] == b'!' && anchor.is_empty() && is_audio_target(note) {
            tagify_urls(&rest[..i - 1], urls, evs);
            let alt = if alias.is_empty() { note } else { alias };
            evs.push(Event::Html(host.audio(note, alt).into()));
            rest = &rest[i + 2 + j + 2..];
            continue;
        }
        tagify_urls(&rest[..i], urls, evs);
        let cls = if note.is_empty() || resolve(notes, l).is_some() {
            "wiki"
        } else {
            "wiki wiki-unresolved"
        };
        evs.push(Event::Html(
            format!(
                "<a href=\"#\" class=\"{cls}\" data-note=\"{}\" data-anchor=\"{}\">{}</a>",
                esc(note),
                esc(anchor.trim_start_matches('#')),
                esc(&link_label(note, anchor, alias, reading))
            )
            .into(),
        ));
        rest = &rest[i + 2 + j + 2..];
    }
    if !rest.is_empty() {
        tagify_urls(rest, urls, evs);
    }
}

/// R10.3 block id: ` ^id` (letters/digits/-) at the very end of a block ->
/// (text without it, id). Obsidian hides it in reading view, shows a small grey
/// label in LP — both via CSS on span.blockid.
pub fn split_block_id(s: &str) -> Option<(&str, &str)> {
    let t = s.trim_end();
    let i = t.rfind(" ^")?;
    let id = &t[i + 2..];
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    Some((&t[..i], id))
}

/// listlinks REQ-4: bare `http://` / `https://` URLs in plain text -> (start,
/// end) byte spans, GFM extended-autolink style: the URL starts at the string
/// start or after whitespace / `(` / `*` / `_` / `~` / `"`, runs to the next
/// whitespace or `<`, then sheds trailing `?!.,:;*_~'"` and any `)` that has no
/// matching `(` inside the URL. Only ever fed text that is not code and not
/// inside a link (render_with_br passes `urls=false` there), so a URL in a code
/// span or in a link label stays literal.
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

/// listlinks REQ-3: the target of a scheme-less markdown link `[label](Note.md)`
/// as a wikilink token `note#anchor` — %XX decoded, a trailing `.md` dropped,
/// `./` prefix dropped. Never becomes an href (S1): the anchor it feeds is
/// `href="#"` + data-note, exactly like a wikilink.
fn md_link_target(dest: &str) -> String {
    let b = dest.as_bytes();
    let mut v = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                v.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        v.push(b[i]);
        i += 1;
    }
    let d = String::from_utf8_lossy(&v).into_owned();
    let d = d.strip_prefix("./").unwrap_or(&d).to_string();
    let (note, anchor) = match d.find('#') {
        Some(i) => (d[..i].to_string(), d[i..].to_string()),
        None => (d, String::new()),
    };
    let note = note.strip_suffix(".md").map(str::to_string).unwrap_or(note);
    format!("{note}{anchor}")
}

/// listlinks REQ-3 guard: which scheme-less markdown link targets may become an
/// internal link. No ':' anywhere (a scheme in disguise stays S1 literal text),
/// no absolute path, no `..` segment (a note link never walks out of the vault;
/// those stay literal text exactly as before).
pub fn md_link_internal_ok(dest: &str) -> bool {
    let d = md_link_target(dest);
    !dest.is_empty()
        && !dest.contains(':')
        && !d.contains(':')
        && !d.starts_with('/')
        && !d.starts_with('\\')
        && !d.split(['/', '\\']).any(|s| s == "..")
}

/// text -> Text / bare-URL anchors (REQ-4, when `urls`) / tag pills
fn tagify_urls(buf: &str, urls: bool, evs: &mut Vec<Event>) {
    let mut at = 0;
    if urls {
        for (a, b) in url_spans(buf) {
            tagify(&buf[at..a], evs);
            let u = esc(&buf[a..b]);
            evs.push(Event::Html(format!("<a href=\"{u}\" class=\"ext\" rel=\"noopener\">{u}</a>").into()));
            at = b;
        }
    }
    tagify(&buf[at..], evs);
}

/// tags: inline #tag -> pill anchor (label + data-tag escaped like wikilinks).
/// Only ever fed text between wikilinks, never code (linkify's callers skip
/// code blocks/spans + frontmatter), so `#tag` in code stays literal.
fn tagify(buf: &str, evs: &mut Vec<Event>) {
    let mut at = 0;
    for (a, b) in tag_spans(buf) {
        evs.push(Event::Text(buf[at..a].to_string().into()));
        let t = esc(&buf[a + 1..b]);
        evs.push(Event::Html(format!("<a href=\"#\" class=\"tag\" data-tag=\"{t}\">#{t}</a>").into()));
        at = b;
    }
    if at < buf.len() {
        evs.push(Event::Text(buf[at..].to_string().into()));
    }
}

pub fn render_md(host: &dyn Embeds, content: &str, notes: &[String]) -> String {
    render_with(host, content, notes, &[], false)
}

/// S1 (docs/security-review.md): scheme of a markdown link/image target,
/// lowercased, or None when there is none (relative / fragment / bare word).
pub fn url_scheme(url: &str) -> Option<String> {
    let i = url.find(':')?;
    let s = &url[..i];
    let mut cs = s.chars();
    let ok = cs.next().is_some_and(|c| c.is_ascii_alphabetic())
        && cs.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    ok.then(|| s.to_ascii_lowercase())
}

/// S1: only these schemes survive as `<a class="ext">`; everything else
/// (javascript:, data:, file:, vbscript:, relative paths — the webview would
/// navigate the app window itself) is rendered as literal text.
///
/// R29.10: `image` is ALWAYS false-ing. No scheme whatsoever mints an `<img>`
/// — a note must not be able to cause a network fetch, so the renderer refuses
/// to mint a remote src at all and the CSP's `img-src` is only the backstop.
/// Two independent layers: widening one of them must not open the door.
/// A schemed image target takes `image_html`'s banner branch instead (R29.4).
pub fn ext_ok(url: &str, image: bool) -> bool {
    if image {
        return false;
    }
    matches!(url_scheme(url).as_deref(), Some("http" | "https" | "mailto"))
}

/// R29.10: is this image target REMOTE — i.e. would rendering it fetch bytes
/// over the network? http(s) only; `file:`/`data:`/`javascript:` are S1's
/// business (literal text) and are left exactly where they were.
pub fn is_remote_img(url: &str) -> bool {
    matches!(url_scheme(url).as_deref(), Some("http" | "https"))
}

/// rvtask R2 (notes/req-rvtask.md §4): reading-view task boxes.
///
/// Each box carries `data-line` = the 0-based FILE line of its "[" — not a
/// block index, not Obsidian's section-relative number (§3 Q4) — so the click path
/// can patch exactly that line: a duplicate task maps by position, a nested /
/// quoted / callout / numbered one by its own line (Q3). The status byte is read
/// from the SOURCE, so "[X]" stays distinguishable from "[x]" (data-task), and
/// a custom status ("[/]" "[-]" "[>]" "[?]" …) is a CHECKED task (Q2), which
/// pulldown-cmark does not know: it arrives as the item's leading text.
/// Off (reading=false) the renderer is byte-identical to before: live preview
/// renders per block, where a line number would be block-relative and wrong.
struct TaskScan<'a> {
    src: &'a str,
    on: bool,
    nl: Vec<usize>,         // byte offsets of every '\n'
    item: Option<usize>,    // evs index of the Start(Item) whose first content we have not seen yet
}

impl<'a> TaskScan<'a> {
    fn new(src: &'a str, on: bool) -> Self {
        let nl = if on { src.bytes().enumerate().filter(|b| b.1 == b'\n').map(|b| b.0).collect() } else { Vec::new() };
        TaskScan { src, on, nl, item: None }
    }
    /// 0-based line of byte offset `off`
    fn line(&self, off: usize) -> usize {
        self.nl.partition_point(|&n| n < off)
    }
    fn item_at(&mut self, idx: usize) {
        self.item = Some(idx);
    }
    /// any event but a paragraph opening (loose item) or the marker itself ends
    /// the window in which a task marker may appear
    fn step(&mut self, ev: &Event) {
        if !matches!(ev, Event::Start(Tag::Paragraph) | Event::TaskListMarker(_)) {
            self.item = None;
        }
    }
    /// emit the box for status `st` whose "[" is at or after `off`
    fn emit(&mut self, st: char, lb: usize, evs: &mut Vec<Event>) {
        let checked = st != ' ';
        let line = self.line(lb);
        if let Some(i) = self.item.take() {
            let ds = if checked { esc(&st.to_string()) } else { String::new() };
            let cls = if checked { "task-list-item is-checked" } else { "task-list-item" };
            evs[i] = Event::Html(format!("<li class=\"{cls}\" data-task=\"{ds}\">").into());
        }
        let c = if checked { " checked=\"\"" } else { "" };
        evs.push(Event::Html(format!("<input type=\"checkbox\"{c} data-line=\"{line}\"/>").into()));
    }
    /// pulldown's own TaskListMarker (' ' / x / X): read the real status byte
    fn marker(&mut self, st: char, off: usize, evs: &mut Vec<Event>) {
        let lb = self.src[off..].find('[').map_or(off, |i| off + i);
        let real = self.src[lb..].chars().nth(1).filter(|c| matches!(c, ' ' | 'x' | 'X')).unwrap_or(st);
        self.emit(real, lb, evs);
    }
    /// custom status: `buf` (starting at source offset `at`) is the item's first
    /// text and begins "[c]" + space/end with c not ' '/x/X/[/]. Returns how many
    /// bytes of `buf` the marker (and the whitespace after it) consumed.
    fn custom(&mut self, buf: &str, at: usize, evs: &mut Vec<Event>) -> Option<usize> {
        if !self.on || self.item.is_none() {
            return None;
        }
        let mut cs = buf.char_indices();
        if cs.next()?.1 != '[' {
            return None;
        }
        let (_, st) = cs.next()?;
        let (close, rb) = cs.next()?;
        if rb != ']' || matches!(st, ' ' | 'x' | 'X' | '[' | ']') || st.is_whitespace() {
            return None;
        }
        let rest = &buf[close + 1..];
        if !(rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t')) {
            return None;
        }
        // the text event may start at a backslash escape; the "[" is at or after `at`
        let lb = self.src[at..].find('[').map_or(at, |i| at + i);
        self.emit(st, lb, evs);
        Some(buf.len() - rest.trim_start().len())
    }
}

/// #533: the note's frontmatter, blanked for the markdown parser: a "---" FIRST line up to the next "---"
/// or "..." line (trailing spaces/tabs allowed, the rule of ui/props-model.js parse) becomes empty lines,
/// so it renders to nothing and every later line keeps its number. pulldown-cmark's own metadata blocks
/// (ENABLE_YAML_STYLE / PLUSES_DELIMITED) are OFF: they also opened at a "---" pair LATER in the note,
/// which swallowed a thematic break, a setext heading's text and the break after it.
/// An unclosed top "---" is not frontmatter: it stays a thematic break.
pub fn blank_frontmatter(src: &str) -> std::borrow::Cow<'_, str> {
    let is = |l: &str, m: &str| l.trim_end_matches(['\n', '\r', ' ', '\t']) == m;
    let mut lines = src.split_inclusive('\n');
    match lines.next() {
        Some(first) if is(first, "---") => {}
        _ => return std::borrow::Cow::Borrowed(src),
    }
    let mut n = 1usize;
    for l in lines {
        n += 1;
        if is(l, "---") || is(l, "...") {
            let mut end = 0usize;
            for l in src.split_inclusive('\n').take(n) {
                end += l.len();
            }
            let mut out = "\n".repeat(n);
            if !src[..end].ends_with('\n') {
                out.pop(); // the closer is the last line, without a newline
            }
            out.push_str(&src[end..]);
            return std::borrow::Cow::Owned(out);
        }
    }
    std::borrow::Cow::Borrowed(src)
}

/// deep-tasks QE16: Obsidian comments `%%...%%` (inline or across lines) render as
/// nothing in the reading view and in a plugin's MarkdownRenderer.render — stock shows
/// a tasks group heading "%%3%%Normal priority" as "Normal priority". The comment's
/// bytes are dropped but its newlines are kept, so every line number the render maps
/// (task checkboxes, block lines) still names the same source line. Fenced code and
/// inline code spans keep their `%%`; an unclosed `%%` stays literal text.
pub fn strip_comments(src: &str) -> std::borrow::Cow<'_, str> {
    if !src.contains("%%") {
        return std::borrow::Cow::Borrowed(src);
    }
    let mut out = String::with_capacity(src.len());
    let mut fence: Option<(u8, usize)> = None; // (fence char, run length) while inside a fence
    let mut open: Option<(usize, usize)> = None; // (out len, src offset) at an open comment
    let mut line_at = 0usize;
    for line in src.split_inclusive('\n') {
        let b = line.as_bytes();
        if open.is_none() {
            let ind = b.iter().take_while(|&&c| c == b' ').count();
            let run = |ch: u8| b[ind..].iter().take_while(|&&c| c == ch).count();
            if ind <= 3 {
                if let Some((ch, n)) = fence {
                    if run(ch) >= n && line[ind + run(ch)..].trim().is_empty() {
                        fence = None;
                    }
                    out.push_str(line);
                    line_at += line.len();
                    continue;
                }
                let ch = b.get(ind).copied().unwrap_or(0);
                if (ch == b'`' || ch == b'~') && run(ch) >= 3 {
                    fence = Some((ch, run(ch)));
                    out.push_str(line);
                    line_at += line.len();
                    continue;
                }
            } else if fence.is_some() {
                out.push_str(line);
                line_at += line.len();
                continue;
            }
        }
        let mut i = 0usize;
        while i < b.len() {
            if open.is_some() {
                if b[i..].starts_with(b"%%") {
                    open = None;
                    i += 2;
                } else {
                    if b[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
                continue;
            }
            if b[i] == b'`' {
                // inline code span: a backtick run closed by a run of the same length on this line
                let n = b[i..].iter().take_while(|&&c| c == b'`').count();
                let mut j = i + n;
                let mut close = None;
                while j < b.len() {
                    if b[j] == b'`' {
                        let m = b[j..].iter().take_while(|&&c| c == b'`').count();
                        if m == n {
                            close = Some(j + m);
                            break;
                        }
                        j += m;
                    } else {
                        j += 1;
                    }
                }
                let end = close.unwrap_or(i + n);
                out.push_str(&line[i..end]);
                i = end;
                continue;
            }
            if b[i..].starts_with(b"%%") {
                open = Some((out.len(), line_at + i));
                i += 2;
                continue;
            }
            // copy one whole UTF-8 char
            let w = line[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&line[i..i + w]);
            i += w;
        }
        line_at += line.len();
    }
    if let Some((len, at)) = open {
        out.truncate(len);
        out.push_str(&src[at..]);
    }
    std::borrow::Cow::Owned(out)
}

/// reading=true: heading links join with " > " (R10.1). Block ids are emitted
/// as span.blockid in both modes; CSS decides visibility.
pub fn render_with(host: &dyn Embeds, content: &str, notes: &[String], imgs: &[String], reading: bool) -> String {
    render_with_br(host, content, notes, imgs, reading, false)
}

/// #348: Obsidian's `==highlight==` renders as `<mark>` in the reading view (stock DOM:
/// a bare `<mark>`, painted by `--text-highlight-bg`). pulldown-cmark has no such syntax,
/// so this pass runs over the FINAL event list (after linkify), splitting Text events.
/// Rules mirror our live-preview inline scanner (ui/editor.js `["==", "hl", "mark"]`):
/// an opener `==` is followed by a non-space, its closer is the FIRST later `==` and must
/// follow a non-space (else the opener is given up and that `==` may open instead), and
/// the content is never empty (`====` stays literal). Unmatched `==` stays literal text.
/// A pair only forms at one inline depth inside one block (so `<mark>` always nests
/// well-formed: `==a **b** c==` wraps the strong, `**==a** b==` does not pair), and never
/// inside code: code spans are their own events, code/metadata block Text is skipped.
fn mark_highlights(evs: Vec<Event<'_>>) -> Vec<Event<'_>> {
    // an Html event that is block structure (callout frame, embed div, paragraph seam)
    fn html_block(h: &str) -> bool {
        h.contains("<div") || h.contains("</div") || h.contains("<p>") || h.contains("</p>")
    }
    // an ext / internal md-link anchor opened by render_with_br (closed by its own "</a>" event)
    fn html_a_open(h: &str) -> bool {
        h.starts_with("<a ") && !h.contains("</a>")
    }
    // does the neighbour event put a non-space right against a `==` sitting at a Text edge
    fn atom(ev: Option<&Event>, at_start: bool) -> bool {
        match ev {
            Some(Event::Text(n)) => {
                let c = if at_start { n.chars().next() } else { n.chars().next_back() };
                c.is_some_and(|c| !c.is_whitespace())
            }
            Some(Event::Code(_) | Event::InlineMath(_)) => true,
            Some(Event::Html(h)) => !html_block(h),
            Some(Event::Start(_)) => at_start,
            Some(Event::End(_)) => !at_start,
            _ => false,
        }
    }
    fn inline_start(t: &Tag) -> bool {
        matches!(t, Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Superscript | Tag::Subscript)
    }
    fn inline_end(t: &TagEnd) -> bool {
        matches!(t, TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Superscript | TagEnd::Subscript)
    }
    // (event index, byte offset of the `==`, is opener)
    let mut cuts: Vec<(usize, usize, bool)> = Vec::new();
    let mut open: Vec<Option<(usize, usize)>> = vec![None];
    let mut code = false;
    for (k, ev) in evs.iter().enumerate() {
        match ev {
            Event::Start(Tag::CodeBlock(_) | Tag::MetadataBlock(_)) => {
                code = true;
                open = vec![None];
            }
            Event::End(TagEnd::CodeBlock | TagEnd::MetadataBlock(_)) => {
                code = false;
                open = vec![None];
            }
            _ if code => {}
            Event::Start(t) if inline_start(t) => open.push(None),
            Event::End(t) if inline_end(t) => {
                if open.len() > 1 {
                    open.pop();
                }
            }
            Event::Html(h) if html_a_open(h) => open.push(None),
            Event::Html(h) if &**h == "</a>" => {
                if open.len() > 1 {
                    open.pop();
                }
            }
            Event::Html(h) if html_block(h) => open = vec![None],
            Event::Start(_) | Event::End(_) | Event::Rule => open = vec![None],
            Event::Text(t) => {
                let s: &str = t;
                let b = s.as_bytes();
                let mut i = 0usize;
                while i + 1 < b.len() {
                    if !(b[i] == b'=' && b[i + 1] == b'=') {
                        i += 1;
                        continue;
                    }
                    let d = open.len() - 1;
                    if let Some((ok, oo)) = open[d] {
                        if ok == k && oo + 2 == i {
                            // empty content: this opener fails, rescan from its second '='
                            open[d] = None;
                            i = oo + 1;
                            continue;
                        }
                        // '=' is ASCII, so i and i + 2 are char boundaries
                        let prev_ok = match s[..i].chars().next_back() {
                            None => k > 0 && atom(evs.get(k - 1), false),
                            Some(c) => !c.is_whitespace(),
                        };
                        open[d] = None;
                        if prev_ok {
                            cuts.push((ok, oo, true));
                            cuts.push((k, i, false));
                            i += 2;
                            continue;
                        }
                    }
                    let next_ok = match s[i + 2..].chars().next() {
                        None => atom(evs.get(k + 1), true),
                        Some(c) => !c.is_whitespace(),
                    };
                    if next_ok {
                        open[d] = Some((k, i));
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            // code spans, math, breaks, task markers, inline html: content atoms, no seam
            _ => {}
        }
    }
    if cuts.is_empty() {
        return evs;
    }
    cuts.sort_unstable();
    let mut out = Vec::with_capacity(evs.len() + cuts.len() * 2);
    let mut c = 0usize;
    for (k, ev) in evs.into_iter().enumerate() {
        if c >= cuts.len() || cuts[c].0 != k {
            out.push(ev);
            continue;
        }
        let Event::Text(t) = ev else { unreachable!("cuts only index Text events") };
        let t: &str = &t;
        let mut last = 0usize;
        while c < cuts.len() && cuts[c].0 == k {
            let (_, at, opener) = cuts[c];
            if at > last {
                out.push(Event::Text(t[last..at].to_string().into()));
            }
            out.push(Event::Html(if opener { "<mark>" } else { "</mark>" }.into()));
            last = at + 2;
            c += 1;
        }
        if last < t.len() {
            out.push(Event::Text(t[last..].to_string().into()));
        }
    }
    out
}

/// goal/linebreak REQ-3..14: `soft_br` = Obsidian's reading view with "Strict line
/// breaks" OFF (its default): a SOFT break inside a paragraph, list item,
/// quote or emphasis renders as `<br>`, i.e. its own row. Only `SoftBreak`
/// events are touched: code blocks (Text), tables (no soft breaks), `$$` math
/// (one DisplayMath event) and headings never carry one, which is exactly
/// Obsidian's REQ-16 "unaffected" set. Live preview passes false (REQ-17: it
/// shows source lines; its blocks never render a multi-line paragraph).
pub fn render_with_br(host: &dyn Embeds, content: &str, notes: &[String], imgs: &[String], reading: bool, soft_br: bool) -> String {
    // deep-tasks QE16: the reading render drops %%comments%% (newlines kept, so line maps hold)
    let stripped = if reading { strip_comments(content) } else { std::borrow::Cow::Borrowed(content) };
    let content: &str = &stripped;
    let fm = blank_frontmatter(content);
    let content: &str = &fm;
    // Security (docs/security-review.md H1): .md files are untrusted, so raw
    // HTML events are demoted to text (push_html escapes Text). Wikilinks are
    // linkified at the EVENT level — label and data-note attr escaped — so our
    // anchors are the only HTML that survives. Code blocks/spans untouched.
    // NB: pulldown emits "[" "[" "Ideas" "]" "]" as SEPARATE Text events, so
    // consecutive text is coalesced in `buf` before the wikilink scan.
    let mut evs: Vec<Event> = Vec::new();
    let mut buf = String::new();
    let mut in_code = false;
    let mut demoted: Vec<Option<String>> = Vec::new(); // S1: per open link/image, Some(text tail) when rendered as text
    // R29.2: Some((target, alt so far)) while inside a vault-relative image
    let mut img_alt: Option<(String, String)> = None;
    // pulldown's own ENABLE_WIKILINKS would consume [[..]] before our pass;
    // SMART_PUNCTUATION would curl quotes/apostrophes inside link targets,
    // breaking [[name]] -> filename fidelity
    let mut opts = Options::all();
    // #533: frontmatter is blanked above (blank_frontmatter); pulldown's metadata blocks also opened at a
    // "---" pair later in the note and swallowed it
    opts.remove(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
    opts.remove(Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS);
    opts.remove(Options::ENABLE_WIKILINKS);
    opts.remove(Options::ENABLE_SMART_PUNCTUATION);
    // #59: GFM "alerts" would eat a bare `> [!note]` line (5 types only, no fold, no
    // title) into <blockquote class="markdown-alert-note">; callouts are ours (callout.rs).
    // ENABLE_GFM gates nothing else in pulldown-cmark 0.13.
    opts.remove(Options::ENABLE_GFM);
    // #59 callout state: one frame per open blockquote, Some((head, content div open))
    // for a callout. `hdr`: 0 = no header pending, 1 = header paragraph not yet open,
    // 2 = in it with the `[!type]` marker still in `buf`, 3 = in the title text.
    let mut co: Vec<Option<(callout::Head, bool)>> = Vec::new();
    let mut hdr = 0u8;
    let mut hdr_line: &str = "";
    let mut hdr_empty = true;
    // rvtask R2: reading view only — every task checkbox carries the 0-based FILE line of
    // its "[" (duplicates / nested / quoted / numbered map exactly), custom statuses
    // ("[/]" "[-]" ...) are tasks too (Obsidian Q2), and the li gets data-task + is-checked (Q5).
    let mut tk = TaskScan::new(content, reading);
    let mut buf_at = 0usize; // source offset of buf's first byte
    for (ev, range) in Parser::new_ext(content, opts).into_offset_iter() {
        // inside `![alt](rel.png)`: swallow the inner events, keep their text as
        // the alt attribute. Nothing here reaches linkify — an alt is not a place
        // where a wikilink or a tag renders, in either engine.
        if let Some((_, alt)) = img_alt.as_mut() {
            match ev {
                Event::Text(t) | Event::Code(t) => alt.push_str(&t),
                Event::End(TagEnd::Image) => {
                    let (target, alt) = img_alt.take().expect("img_alt set");
                    evs.push(Event::Html(host.image(imgs, &target, &alt).into()));
                }
                _ => {}
            }
            continue;
        }
        match ev {
            // demoted raw html + plain text both join the scan buffer
            Event::Text(t) | Event::Html(t) | Event::InlineHtml(t) if !in_code => {
                if buf.is_empty() {
                    buf_at = range.start;
                }
                buf.push_str(&t)
            }
            // #185: a dollar pair with whitespace just inside it (`$ a$`, `$a $`) is text, not
            // inline math (Obsidian's rule, observed on stock 1.13.7: "$ a$" renders literally)
            Event::InlineMath(t) if !in_code && (t.starts_with(char::is_whitespace) || t.ends_with(char::is_whitespace)) => {
                if buf.is_empty() {
                    buf_at = range.start;
                }
                buf.push('$');
                buf.push_str(&t);
                buf.push('$');
            }
            other => {
                // #59: a callout's header is its first paragraph. Anything else first
                // (no paragraph, e.g. a setext heading) leaves the title at its default.
                if hdr == 1 {
                    if matches!(other, Event::Start(Tag::Paragraph)) {
                        hdr = 2;
                        continue;
                    }
                    if let Some(Some((h, _))) = co.last() {
                        evs.push(Event::Html(format!("{}{}", callout::default_title(&h.ty), callout::close_title(h)).into()));
                    }
                    hdr = 0;
                }
                // #59: the first event of a callout's body opens its content div
                if hdr == 0 && !matches!(other, Event::End(TagEnd::BlockQuote(_))) {
                    if let Some(Some((_, open))) = co.last_mut() {
                        if !*open {
                            *open = true;
                            evs.push(Event::Html(callout::CONTENT_OPEN.into()));
                        }
                    }
                }
                // #59: the header text starts with the `[!type]f` marker: drop it, the
                // rest of the line is the title (still linkified + escaped below)
                if hdr == 2 && !buf.is_empty() {
                    if let Some(Some((h, _))) = co.last() {
                        callout::strip_marker(&mut buf, hdr_line, h);
                    }
                    hdr = 3;
                    hdr_empty = buf.trim().is_empty();
                }
                // rvtask: a custom-status marker "[c] " opening a list item arrives as
                // plain text — pulldown only knows ' ' / x / X. Strip it, emit the box.
                if !buf.is_empty() {
                    if let Some(n) = tk.custom(&buf, buf_at, &mut evs) {
                        buf.drain(..n);
                    }
                }
                tk.step(&other);
                if !buf.is_empty() {
                    // R10.3: ` ^id` closing a paragraph / list item / heading
                    let block_end = matches!(
                        other,
                        Event::End(TagEnd::Paragraph | TagEnd::Item | TagEnd::Heading(_))
                    );
                    match if block_end { split_block_id(&buf) } else { None } {
                        Some((text, id)) => {
                            linkify(host, text, notes, imgs, reading, demoted.iter().all(Option::is_some), &mut evs);
                            let id = esc(id);
                            evs.push(Event::Html(
                                format!("<span class=\"blockid\" data-bid=\"{id}\">^{id}</span>").into(),
                            ));
                        }
                        None => linkify(host, &buf, notes, imgs, reading, demoted.iter().all(Option::is_some), &mut evs),
                    }
                    buf.clear();
                }
                // #59: the title is the header's FIRST line. A line break closes it and
                // the rest of that paragraph opens the body; the paragraph's end closes it
                // with no body yet (the content div opens on the next block, if any).
                if hdr == 3 {
                    let brk = matches!(other, Event::SoftBreak | Event::HardBreak);
                    if brk || matches!(other, Event::End(TagEnd::Paragraph)) {
                        if let Some(Some((h, open))) = co.last_mut() {
                            let t = if hdr_empty { callout::default_title(&h.ty) } else { String::new() };
                            evs.push(Event::Html(format!("{t}{}", callout::close_title(h)).into()));
                            if brk {
                                *open = true;
                                evs.push(Event::Html(format!("{}<p>", callout::CONTENT_OPEN).into()));
                            }
                        }
                        hdr = 0;
                        continue;
                    }
                    hdr_empty = false;
                }
                match other {
                    // #59: a blockquote opening with `[!type]` is a callout (callout.rs)
                    Event::Start(Tag::BlockQuote(_)) => {
                        let line = callout::first_line(content, range.start);
                        match callout::head(line) {
                            Some(h) if hdr == 0 => {
                                evs.push(Event::Html(callout::open(&h).into()));
                                hdr = 1;
                                hdr_line = line;
                                hdr_empty = true;
                                co.push(Some((h, false)));
                                continue;
                            }
                            _ => co.push(None),
                        }
                    }
                    Event::End(TagEnd::BlockQuote(_)) => {
                        if let Some(Some((h, open))) = co.pop() {
                            if hdr != 0 {
                                // header never closed (an empty quote body): close it now
                                let t = if hdr_empty { callout::default_title(&h.ty) } else { String::new() };
                                evs.push(Event::Html(format!("{t}{}", callout::close_title(&h)).into()));
                                hdr = 0;
                            }
                            evs.push(Event::Html(if open { "</div></div>\n" } else { "</div>\n" }.into()));
                            continue;
                        }
                    }
                    Event::TaskListMarker(checked) if reading => {
                        tk.marker(if checked { 'x' } else { ' ' }, range.start, &mut evs);
                        continue;
                    }
                    Event::Start(Tag::Item) if reading => {
                        tk.item_at(evs.len());
                    }
                    // goal/linebreak: Obsidian's non-strict reading view (see render_with_br)
                    Event::SoftBreak if soft_br => {
                        evs.push(Event::HardBreak);
                        continue;
                    }
                    Event::Start(Tag::CodeBlock(_) | Tag::MetadataBlock(_)) => in_code = true,
                    Event::End(TagEnd::CodeBlock | TagEnd::MetadataBlock(_)) => in_code = false,
                    // S1: standard links / images — scheme allowlist. Allowed link ->
                    // our own anchor (class ext, rel noopener; main.js routes clicks to
                    // open_external). Allowed image -> pulldown's own <img> (src escaped
                    // by push_html). Anything else -> the literal `[label](url)` as TEXT.
                    Event::Start(Tag::Link { link_type, dest_url, title, .. }) => {
                        if ext_ok(&dest_url, false) {
                            let t = if title.is_empty() { String::new() } else { format!(" title=\"{}\"", esc(&title)) };
                            evs.push(Event::Html(format!("<a href=\"{}\" class=\"ext\" rel=\"noopener\"{t}>", esc(&dest_url)).into()));
                            demoted.push(None);
                        } else if url_scheme(&dest_url).is_none()
                            && md_link_internal_ok(&dest_url)
                            && !matches!(link_type, LinkType::Autolink | LinkType::Email)
                        {
                            // listlinks REQ-3: `[label](Note.md)` is an INTERNAL link
                            // (Obsidian: same styling/click as a wikilink). It becomes our
                            // wikilink anchor — href="#", target only in data-note —
                            // so S1 still never mints a relative href the webview
                            // could navigate the app window to.
                            let l = md_link_target(&dest_url);
                            let (note, anchor, _) = link_parts(&l);
                            let cls = if note.is_empty() || resolve(notes, &l).is_some() { "wiki" } else { "wiki wiki-unresolved" };
                            let t = if title.is_empty() { String::new() } else { format!(" title=\"{}\"", esc(&title)) };
                            evs.push(Event::Html(
                                format!(
                                    "<a href=\"#\" class=\"{cls}\" data-note=\"{}\" data-anchor=\"{}\"{t}>",
                                    esc(note),
                                    esc(anchor.trim_start_matches('#'))
                                )
                                .into(),
                            ));
                            demoted.push(None);
                        } else {
                            let auto = matches!(link_type, LinkType::Autolink | LinkType::Email);
                            if !auto { evs.push(Event::Text("[".into())); }
                            demoted.push(Some(if auto { String::new() } else { format!("]({dest_url})") }));
                        }
                        continue;
                    }
                    Event::End(TagEnd::Link) => {
                        match demoted.pop().flatten() {
                            Some(tail) => { if !tail.is_empty() { evs.push(Event::Text(tail.into())); } }
                            None => evs.push(Event::Html("</a>".into())),
                        }
                        continue;
                    }
                    // R29.2: a target with NO scheme is a vault-relative image.
                    // Its alt text arrives as the events BETWEEN Start and End,
                    // so capture them (img_alt) instead of letting them reach the
                    // wikilink scan, and emit our own <img> at the End.
                    Event::Start(Tag::Image { ref dest_url, .. })
                        if url_scheme(dest_url).is_none() =>
                    {
                        img_alt = Some((dest_url.to_string(), String::new()));
                        continue;
                    }
                    Event::Start(Tag::Image { ref dest_url, .. }) => {
                        if ext_ok(dest_url, true) {
                            // DEAD in a correct build: `ext_ok(_, true)` is false for
                            // every scheme (R29.10). This is the branch that would mint
                            // pulldown's own `<img src="https://…">` — it is what
                            // docs/negctl-remote-img/ restores, and the moment it lives
                            // the note is a beacon. Kept, and only kept, so the control
                            // has something to turn red.
                            demoted.push(None);
                        } else if is_remote_img(dest_url) {
                            // R29.10: http(s) image -> R29.4's banner, same as a missing
                            // local target. No <img>, and the URL never reaches the DOM.
                            img_alt = Some((dest_url.to_string(), String::new()));
                            continue;
                        } else {
                            // S1 unchanged: any OTHER scheme (file:, data:, javascript:)
                            // stays literal text — `imgsec`'s ZJ-File asserts exactly that.
                            evs.push(Event::Text("![".into()));
                            demoted.push(Some(format!("]({dest_url})")));
                            continue;
                        }
                    }
                    Event::End(TagEnd::Image) => {
                        if let Some(tail) = demoted.pop().flatten() {
                            evs.push(Event::Text(tail.into()));
                            continue;
                        }
                    }
                    _ => {}
                }
                evs.push(other);
            }
        }
    }
    if !buf.is_empty() {
        linkify(host, &buf, notes, imgs, reading, demoted.iter().all(Option::is_some), &mut evs);
    }
    // #348: ==highlight== -> <mark> (stock reading view), after linkify so link/tag html is never split
    let evs = mark_highlights(evs);
    let mut out = String::new();
    html::push_html(&mut out, evs.into_iter());
    // R15.11: pulldown-cmark emits "<input .../>\n" for task markers; that newline is a rendered space (~4px) between the
    // custom checkbox box and the text, which the design does not want (box->text = box + margin only).
    out.replace("type=\"checkbox\"/>\n", "type=\"checkbox\"/>").replace("checked=\"\"/>\n", "checked=\"\"/>")
}

/// R35 SCROLL SYNC: the 1-based SOURCE LINE on which each TOP-LEVEL block of
/// `content` begins, in the same order `render` emits its top-level elements.
///
/// This is the mapping the reading view cannot otherwise have: the rendered
/// HTML carries no line information, and a pixel copy between the two
/// scrollers is wrong by construction (the reading document re-flows to a
/// different height — measured at 0.868x the edit document on the scroll
/// fixture, and NOT uniformly, so no scale factor exists either).
///
/// It is derived from the SAME parser, with the SAME options, that produced
/// the HTML — a second, hand-rolled block splitter in JS would drift from the
/// renderer the first time either changed. Depth 0 only: a nested paragraph
/// inside a list item is not a top-level element.
pub fn block_lines_of(content: &str) -> Vec<u32> {
    let fm = blank_frontmatter(content); // #533: as the renderer (no pulldown metadata blocks)
    let content: &str = &fm;
    let mut opts = Options::all();
    opts.remove(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);
    opts.remove(Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS);
    opts.remove(Options::ENABLE_WIKILINKS);
    opts.remove(Options::ENABLE_SMART_PUNCTUATION);
    opts.remove(Options::ENABLE_GFM); // #59: same options as the renderer (callouts are ours)
    // byte offset -> 1-based line, walked once in step with the (monotonic) block starts
    let mut nl: Vec<usize> = vec![0];
    for (i, b) in content.bytes().enumerate() {
        if b == b'\n' {
            nl.push(i + 1);
        }
    }
    let line_of = |off: usize| -> u32 {
        match nl.binary_search(&off) {
            Ok(i) => (i + 1) as u32,
            Err(i) => i as u32, // i = count of line starts <= off
        }
    };
    let mut depth = 0i32;
    let mut out = Vec::new();
    for (ev, range) in Parser::new_ext(content, opts).into_offset_iter() {
        match ev {
            // a metadata block (frontmatter) is parsed but renders to NOTHING,
            // so it must not consume an element slot in the map
            Event::Start(Tag::MetadataBlock(_)) => depth += 1,
            Event::End(TagEnd::MetadataBlock(_)) => depth -= 1,
            Event::Start(_) => {
                if depth == 0 {
                    out.push(line_of(range.start));
                }
                depth += 1;
            }
            Event::End(_) => depth -= 1,
            Event::Rule => {
                if depth == 0 {
                    out.push(line_of(range.start));
                }
            }
            _ => {}
        }
    }
    out
}

/// the reading view's block map: from the text the reading render keeps, i.e. with its
/// %%comments%% dropped (a comment-only paragraph renders no element, so it takes no slot)
pub fn reading_block_lines(content: &str) -> Vec<u32> {
    block_lines_of(&strip_comments(content))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// a front end that marks where each embed kind landed (what web/desktop plug in)
    struct Tag3;
    impl Embeds for Tag3 {
        fn image(&self, _: &[String], t: &str, _: &str) -> String {
            format!("<i data-t=\"{}\"></i>", esc(t))
        }
        fn pdf(&self, _: &[String], t: &str, f: &str, _: &str) -> String {
            format!("<p data-t=\"{}\" data-f=\"{}\"></p>", esc(t), esc(f))
        }
        fn audio(&self, t: &str, _: &str) -> String {
            format!("<a data-t=\"{}\"></a>", esc(t))
        }
    }

    #[test]
    fn renders_markdown_and_wikilinks_without_a_host_fs() {
        let notes = vec!["Other.md".to_string()];
        let h = render_md(&Tag3, "# Title\n\nsee [[Other]] and [[Missing]]\n", &notes);
        assert!(h.contains("<h1>Title</h1>"), "{h}");
        assert!(h.contains("data-note=\"Other\""), "{h}");
        assert!(h.contains("Missing"), "{h}");
    }

    #[test]
    fn embeds_route_through_the_host() {
        let h = render_with(&Tag3, "![[pic.png]] ![[f.pdf#page=2]] ![[r.webm]]\n", &[], &[], true);
        assert!(h.contains("<i data-t=\"pic.png\">"), "{h}");
        assert!(h.contains("<p data-t=\"f.pdf\" data-f=\"page=2\">") || h.contains("data-f=\"#page=2\""), "{h}");
        assert!(h.contains("<a data-t=\"r.webm\">"), "{h}");
    }

    #[test]
    fn block_lines_skip_frontmatter() {
        assert_eq!(block_lines_of("---\na: 1\n---\n# H\n\npara\n"), vec![4, 6]);
        assert!(is_img_target("x.PNG") && is_pdf_target("a.pdf") && is_audio_target("r.webm") && !is_audio_target(".mp3"));
    }

    /// develop #533/#534 (ported from desktop main.rs reading_view_metadata_only_at_line_one, so the web
    /// build renders the same): only a "---" block on LINE 1 is frontmatter; a later "---" pair is a
    /// thematic break + a setext H2; an unclosed top "---" is a break; line numbers are kept
    #[test]
    fn metadata_only_at_line_one() {
        let r = |s: &str| render_with_br(&Tag3, s, &[], &[], true, false);
        let later = r("C:f05\n\n---\na: 1\n---\n\nafter\n");
        assert!(later.contains("<hr") && later.contains(">a: 1</h2>") && later.contains("after"), "{later}");
        assert_eq!(block_lines_of("C:f05\n\n---\na: 1\n---\n\nafter\n"), vec![1, 3, 4, 7]);
        for fm in ["---\na: 1\n---\nbody\n", "---\na: 1\n...\nbody\n", "---\n---\nbody\n", "---  \r\na: 1\r\n---\r\nbody\r\n"] {
            let h = r(fm);
            assert!(!h.contains("<hr") && !h.contains("a: 1") && h.contains("<p>body</p>"), "{fm:?} -> {h}");
        }
        assert_eq!(blank_frontmatter("---\na: 1\n---"), "\n\n");
        let open = r("---\n\nbody\n");
        assert!(open.contains("<hr") && open.contains("<p>body</p>"), "{open}");
        assert_eq!(r("a\n\n---\n\nb\n").matches("<hr").count(), 1);
    }
}
