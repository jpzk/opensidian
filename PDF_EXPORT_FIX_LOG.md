# PDF export: MathJax selection, footer spacing, blank trailing page

This file records all work done on the PDF export issues. It is a work log
for this branch, not product documentation.

## Requested fixes (Italian original)

1. Text selection is strange when selecting LaTeX math, for example the
   `cases` formula `$$ x:\begin{cases} ... \end{cases} \quad y:\begin{cases} ... \end{cases} $$`.
2. Replicate precisely the spacing between the last sentence and the page
   edge when page numbers are enabled.
3. Some documents with LaTeX at the very end create a blank page.

## 1. MathJax CHTML text selection

### Root causes found

- MathJax CHTML draws most glyphs with `mjx-c::before { content: "..." }`.
  PDF text extraction / selection sees pseudo-element text as separate text
  after normal text, in a bad order.
- Stretchy glyphs (braces, bars, arrows, over/under braces) are pseudo-elements
  with CSS transforms such as `scaleY(500)` / `scaleX(500)`. This produces huge
  text bounding boxes in the PDF (for example a `⎪` with y from -1965 to 1468 pt).
- A baseline PDF was rendered before the fix; selection showed normal text first
  and math glyphs later with enormous coordinates.

### Approach tried and rejected

- Native WebKit MathML output was tested as a replacement. It changed
  spacing/appearance and produced odd brace order. Rejected to keep the
  CHTML visuals identical.

### Implemented solution

In `src-tauri/src/pdfexport.rs`, inside `MATH_READY_JS`:

- Added `unq(s)` to decode CSS `content` strings (quotes and hex escapes).
- Added glyph metric tables (font units / 1000):
  - `VEXT`: `⎪ 23AA [[384,504]]`, `⎜ 239C [[291,417]]`,
    `⎢ 23A2 [[319,403]]`, `∣ 2223 [[145,188]]`,
    `∥ 2225 [[145,188],[367,410]]`, `⏐ 23D0 [[312,355]]`
  - `HEXT`: en dash `– 2013 [248,285]`, minus `− 2212 [230,270]`,
    overbrace ext `E154 [0,120]`
- Added `fixMath()`:
  - Injects a style rule:
    - `mjx-c.os-mjx-t::before { content: none !important }`
    - `mjx-c.os-mjx-x::before { visibility: hidden !important }`
  - Uses **two passes** (first measure all computed styles and geometry, then
    mutate DOM), because mutating normal glyphs changes table widths for later
    elements. Before the second pass, bar widths were stale (for example
    12.796 px instead of 16.734 px).
  - Normal glyphs (`mjx-c` not inside `mjx-ext`):
    - Add class `os-mjx-t`, set `textContent` to the decoded character, remove
      pseudo content, move pseudo padding top/bottom/left to the element.
    - Dropping padding-right keeps auto width close to glyph advance; some
      spacing may shift by a fraction of a pixel.
  - Vertical stretchy extensions (`mjx-stretchy-v > mjx-ext > mjx-c`):
    - Hide pseudo and add class `os-mjx-x`.
    - Add a **single** `span.os-mjx-bar` to the stretchy container, positioned
      absolute. For one segment use `border-left`; for two segments (double bar)
      use one span with `border-left` + `border-right`. This was needed because
      multiple absolute child spans inside the extension printed only the first
      one in WebKit PDF; a CSS gradient background did not print at all.
    - Position/width come from the metric table times font size.
  - Horizontal stretchy extensions (`mjx-stretchy-h > mjx-ext > mjx-c`):
    - Hide pseudo and add class `os-mjx-x`.
    - Add one `span.os-mjx-bar` inside the `mjx-c`: width = extension width,
      `top = pseudoPaddingTop - yMax * fontSize`,
      `height = (yMax - yMin) * fontSize`.
    - First used `height - yMax*fs`; that put overbrace arms 4 px too low. The
      `paddingTop - yMax*fs` formula matches the old glyph position.
  - Timing: `fixMath()` is called after `document.fonts.ready` (fallback direct
    call), then `data-math-ready` is set. Running before fonts load produced
    stale layout widths.
- Font metrics were read from the vendored MathJax woff fonts with fontTools
  to derive the tables above.

### Verification done

- Sample document with the exact `cases` formula: rendered PDF compared to the
  pre-fix baseline PNG. Visual difference was tiny (12 pixels over threshold 20
  before the variant tuning); selection text now comes out in natural order,
  no giant coordinates, no giant `⎪`.
- Variant document (`mathvariants2.md`) covering braces, bars, arrows,
  over/underbrace, widehat/widetilde, overline/underline:
  - Started around 6000 differing pixels at 150 dpi.
  - After two-pass measurement, correct horizontal bar top, single-element
    vertical bars and assistive MathML handling, residual differences are small
    clusters: bars are 1 px thicker in some places because WebKit rounds CSS
    background/border boxes to whole CSS pixels; arrows/overline differ by
    antialiasing and thickness; bars are positioned within about 1 px.
  - Overbrace arms now connect visually to the corner/mid pieces.
- `pdftotext -raw` on the sample now shows natural text order:
  `x: y:` followed by the rows, instead of normal text first with huge math
  glyph boxes after it.
- Known residual limits:
  - Thin horizontal/vertical bars can render about 2 px thick at 150 dpi where
    the original glyph stroke was about 1 px; WebKit rounds CSS backgrounds and
    borders to at least one CSS pixel. Geometry and position are correct.
  - Some normal glyph advance widths shift slightly (sub-pixel) because MathJax
    uses pseudo-element padding for advances.
  - PDF raw text order for `cases` puts `x : y :` before the row content; no
    giant boxes or reversed glyph clusters remain.

## 2. Footer spacing and blank trailing page

### Root causes found

- `.export-doc` had a CSS bottom padding after the last block. The print job
  also used a bottom page margin (`footer_margin_mm`). Consequences:
  - On the last page the bottom gap was doubled (CSS padding + page margin),
    so the last sentence sat lower / farther from the page edge than on inner
    pages.
  - Content near the bottom overflowed into an extra page, which contained
    only the page-number footer (blank page).
  - With `margin = None` and page numbers on, an extra 24 px footer strip was
    also added in CSS on top of the page margin.
- The last block's bottom margin survived (`p` 14.0625 px, `.math-block` 1 em),
  adding more overflow at the end of the document.
- MathJax injects a hidden `mjx-assistive-mml` element with
  `position: absolute !important; display: block !important` in a stylesheet
  loaded after the export CSS. Its layout box could extend past the page
  bottom and create a blank trailing page even when no visible ink overflowed.
  A plain `mjx-assistive-mml { display:none !important }` lost to MathJax's
  later same-specificity rule; `.export-doc mjx-assistive-mml` has higher
  specificity and wins.
- `main.rs` used `bottom_margin = if page_numbers { footer_margin } else { margin_mm }`,
  so body bottom spacing depended on page numbers and inner pages with page
  numbers off had no repeated body bottom inset (WebKit does not repeat CSS
  bottom padding after a page break).

### Implemented fixes

- `src-tauri/src/pdfexport.rs`
  - `.export-doc` padding now has **zero bottom padding**:
    `padding: 0 <right> 0 <left>` (the bottom gap lives only in the print
    bottom margin).
  - Added trailing margin reset:
    `.export-doc > :last-child` chain (4 levels) gets
    `margin-bottom: 0 !important`.
  - Added `.export-doc mjx-assistive-mml { display: none !important; }`.
  - Updated `footer_margin_mm` doc comment.
- `src-tauri/src/main.rs`
  - `bottom_margin = footer_margin` always (for both page-number modes).
  - `top_margin` was already passed; unchanged otherwise.
  - Language/i18n changes in the same file were **left out** of this commit
    (see below).

### Verification done

- `blank25.md`: was 2 pages (page 2 only footer), now **1 page**.
- `blank26.md` (extra paragraph before final `cases` math): was 2 pages
  (page 2 only footer), now **1 page** after assistive MathML rule.
- `sample.md`: 1 page.
- Page 1 content geometry for `blank26` now fits inside content area; trailing
  invisible MathML no longer pushes a blank page.
- Footer/body spacing: body bottom gap comes from `footer_margin_mm`
  (Normal: 9.7906 mm page margin + 8.4667 mm body inset = 18.2573 mm on every
  page, last page included). Test fixes pin no CSS bottom padding and the same
  footer margin for page numbers on/off.

## 3. Tests added / updated

In `src-tauri/src/pdfexport.rs` tests:

- Updated pinned padding strings in
  `render_options_apply_font_flags_and_footer_space`:
  - None margin: `padding: 0 0.0000px 0 0.0000px;`
  - Normal margin: `padding: 0 27.0000px 0 30.0000px;`
- Added `trailing_math_does_not_add_bottom_padding_and_a_blank_page`:
  - checks zero CSS bottom padding for body_pad 32/0 and page_numbers on/off,
  - checks last-child margin rule exists,
  - checks `.export-doc mjx-assistive-mml` rule exists,
  - checks `footer_margin_mm` is equal for page numbers on/off.
- `cargo test --locked --bin opensidian pdfexport::tests`: **27 passed,
  0 failed**.
- Temporary ignored harness `tmp_pdf_harness` and its env var hooks
  (`PDF_MD`, `PDF_OUT`, `PDF_DUMP`, `PDF_HTML_OUT`) were removed before commit.
- Temporary files in `src-tauri/target/tmp/` are build artifacts, gitignored,
  not committed (sample/variant Markdown, PDFs, PNG diffs, DOM dumps).
- Not run: full `cargo test --locked` suite (only `pdfexport::tests` was run
  for this commit).

## 4. Files in working tree / commit scope

This commit contains only the PDF export work:

- `src-tauri/src/pdfexport.rs`
- `src-tauri/src/main.rs` — only the two PDF export hunks (`top_margin` call
  and `bottom_margin = footer_margin`)
- `PDF_EXPORT_FIX_LOG.md` (this file)

Left uncommitted in the working tree because they are language/i18n work and
unrelated to PDF export:

- `locales/*/main.ftl` (all languages)
- `src-tauri/src/basescmd.rs`, `src-tauri/src/i18n.rs`
- the `bases_create` language hunk in `src-tauri/src/main.rs`
- `ui/index.html`, `ui/keychain.js`, `ui/main.js`, `ui/plugins/settings.js`,
  `ui/props.js`

## 5. Commit / push

- Branch: `pdf-export-fix`
- Remote: `origin git@github.com:Youseffo13/opensidian.git`
- The commit includes `pdfexport.rs`, the PDF hunks of `main.rs`, and this log.
- Push to `origin/pdf-export-fix`.
