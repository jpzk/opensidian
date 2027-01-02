// SPDX-License-Identifier: GPL-3.0-or-later
//! #608: zoomed out, a canvas image card must keep its picture.
//!
//! Two zoom-out paths hid image cards: canvas-nav.js `.cvn-hide-content` (below the
//! "Zoom threshold" setting every non-group card's container got `visibility: hidden`)
//! and plugins.css `.cvp-lod` (boards under canvas-perf BIG: every card that is not
//! `.cc-media` was drawn as its bare box, its content hidden). canvas-cards.js now marks
//! an image file card `.cc-img` and both rules skip it. Text / note / link / audio /
//! video / PDF cards keep their behaviour; group labels are not touched.
//!
//! Structure test (no webview): reads the shipped ui/ sources.

use std::path::PathBuf;

fn ui(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui").join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// The selector text before `{` of every CSS rule line mentioning `needle`.
fn selectors(src: &str, needle: &str) -> Vec<String> {
    src.lines()
        .filter(|l| l.contains(needle) && l.contains('{') && !l.trim_start().starts_with("//") && !l.trim_start().starts_with("/*"))
        .map(|l| l.split('{').next().unwrap().trim().trim_start_matches('"').to_string())
        .collect()
}

#[test]
fn hide_content_rule_skips_image_cards_only() {
    let nav = ui("plugins/canvas-nav.js");
    let s = selectors(&nav, ".cvn-hide-content .canvas-node");
    assert_eq!(s.len(), 1, "one .cvn-hide-content card rule, got {s:?}");
    let s = &s[0];
    assert!(s.contains(":not(.cc-img)"), "image cards must stay visible below the zoom threshold: {s}");
    // text, note, link, audio/video and PDF cards are still hidden; groups and the card being edited are not
    assert!(s.contains(":not(.canvas-node-group)") && s.contains(":not(.is-editing)"), "{s}");
    assert!(!s.contains("cc-media") && !s.contains("canvas-node-text") && !s.contains("canvas-node-file)"), "{s}");
    assert!(nav.contains("canvas-node-container { visibility: hidden }"), "hide stays paint-only (visibility)");
}

#[test]
fn lod_rules_skip_image_cards() {
    let css = ui("plugins/plugins.css");
    let s = selectors(&css, ".cvp-lod.cvp-lod .canvas-node");
    assert_eq!(s.len(), 2, "two .cvp-lod card rules, got {s:?}");
    for x in &s {
        assert!(x.contains(":not(.cc-img)"), "an image card must not become a bare box: {x}");
        assert!(x.contains(":not(.canvas-node-group)") && x.contains(":not(.cc-media)") && x.contains(":not(.is-editing)"), "{x}");
    }
    // the culled rule (off-screen cards on big boards) is unchanged: culling may still skip far-away images
    let perf = ui("plugins/canvas-perf.js");
    assert!(perf.contains(".canvas-node.cvp-culled, .canvas-edges .cvp-culled { display: none !important }"));
    assert!(!perf.contains("cc-img) { display"), "no image-specific culling rule");
}

#[test]
fn image_cards_are_marked_cc_img() {
    let cards = ui("plugins/canvas-cards.js");
    // the formats the canvas draws as an <img>
    assert!(cards.contains(r#"const IMG = new Set(["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "avif"]);"#));
    let f = cards.find("\n  function file(node, ctx) {").expect("canvas-cards.js file()");
    let body = &cards[f..f + cards[f..].find("\n  function link(").expect("file() end")];
    // re-render (a file card pointed at another file) drops the mark first
    let rm = body.find(r#"classList.remove("cc-media", "cc-img")"#).expect("file() clears cc-img");
    let img = body.find("if (IMG.has(ext)) {").expect("image branch");
    let add = body.find(r#"classList.add("cc-img")"#).expect("image branch adds cc-img");
    let av = body.find("if (AUD.has(ext) || VID.has(ext)) {").expect("audio/video branch");
    assert!(rm < img && img < add && add < av, "cc-img is set in the image branch only");
    assert_eq!(body.matches(r#"add("cc-img")"#).count(), 1);
    // the Render media = off placeholder (before the image branch) is not an image
    let sec = body.find(r#"kind: "secmedia""#).expect("secmedia placeholder");
    assert!(sec < img);
}

#[test]
fn census_reports_image_cards_as_full_detail() {
    let perf = ui("plugins/canvas-perf.js");
    assert!(perf.contains(r#"el.classList.contains("cc-media") || el.classList.contains("cc-img") ? 0 : L"#));
}

#[test]
fn threshold_description_names_images() {
    // the page takes the text by its id, the words are in the locale file
    assert!(ui("plugins/settings.js").contains(r#"r(I18N.t("canvas-set-zth"), I18N.t("canvas-set-zth-desc"), [box])"#));
    let en = ui("../locales/en/main.ftl");
    assert!(en.contains("\ncanvas-set-zth-desc = Below this zoom level text and note cards hide their content (an outline on boards under 200 cards, nothing on bigger ones); images stay visible (100% is the default).\n"));
    for src in [en, ui("plugins/settings.js")] {
        assert!(!src.contains("Below this zoom level cards show only their outline"));
    }
}

#[test]
fn painters_that_skip_cc_file_drop_a_stale_image_mark() {
    // PR #609 review: a card repainted as missing / PDF / canvas preview must not keep an old image exemption
    let media = ui("plugins/canvas-media.js");
    let f = media.find("  function file(node, ctx, next) {").expect("canvas-media file()");
    let body = &media[f..];
    let rm = body.find(r#"classList.remove("cvm-pdf-card", "cc-img", "cc-media")"#).expect("canvas-media clears cc-img");
    assert!(rm < body.find("return missing(node, ctx, p, ext)").expect("missing painter"));
    assert!(rm < body.find("return preview(node, ctx, p)").expect("canvas preview painter"));
    let files = ui("plugins/canvas-files.js");
    let g = files.find("  function file(node, ctx) {").expect("canvas-files file()");
    let fb = &files[g..];
    let rm2 = fb.find(r#"classList.remove("cc-img", "cc-media")"#).expect("canvas-files clears cc-img");
    assert!(rm2 < fb.find("window.CanvasMedia.file(node, ctx, file)").expect("dispatch"));
}
