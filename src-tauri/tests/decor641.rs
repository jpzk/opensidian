// SPDX-License-Identifier: GPL-3.0-or-later
//! #641 "New decoration": the inset-panel layout. Every editor pane is a rounded card on the flat
//! window background (8 px gap around and between the cards, 12 px corner radius, the three greys
//! derived from the theme's own surfaces) and each tab strip ends in a "+" that creates a new note
//! in a new tab. Source tests pin the CSS variables and the wiring; the "+" button runs the REAL
//! newTabBtn in JavaScriptCore (the engine the webview runs) with its collaborators stubbed. The
//! painted geometry (computed radius / gap / colours on the running app) is the box evidence of the
//! PR (coord i641 RESULT.md).
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn ui(f: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui").join(f);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Source of top-level `function NAME(...) { ... }`: brace-matched, skipping strings and comments.
fn func(src: &str, name: &str) -> String {
    let start = [format!("\nfunction {name}("), format!("\nasync function {name}(")]
        .iter()
        .find_map(|h| src.find(h.as_str()))
        .unwrap_or_else(|| panic!("function {name} not in ui/main.js"))
        + 1;
    let b = src.as_bytes();
    let (mut i, mut depth, mut q, mut seen) = (start, 0i32, 0u8, false);
    while i < b.len() {
        let c = b[i];
        if q != 0 {
            if c == b'\\' { i += 2; continue; }
            if c == q { q = 0; }
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' { i += 1; }
            continue;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') { i += 1; }
            i += 2;
            continue;
        } else if c == b'"' || c == b'\'' || c == b'`' {
            q = c;
        } else if c == b'{' {
            depth += 1; seen = true;
        } else if c == b'}' {
            depth -= 1;
            if seen && depth == 0 { return src[start..=i].to_string(); }
        }
        i += 1;
    }
    panic!("unbalanced function {name}");
}

/// The #641 block of ui/style.css: from its banner to the end of the file.
fn deco() -> String {
    let css = ui("style.css");
    let i = css.find("/* ===== #641 NEW DECORATION").expect("#641 block not in ui/style.css");
    css[i..].to_string()
}
/// The THEME TOKENS block of ui/style.css (lint-themes: every colour literal / colour-mix lives there).
/// #678 moved the #641 ribbon/strip mixes and the body.os-deco-flat step into it verbatim.
fn tokens() -> String {
    let css = ui("style.css");
    let i = css.find("/* THEME TOKENS BEGIN */").expect("THEME TOKENS block not in ui/style.css");
    let j = css[i..].find("/* THEME TOKENS END */").expect("THEME TOKENS block not closed") + i;
    css[i..j].to_string()
}
/// Declarations of EVERY rule in `src` whose selector is exactly `sel`, joined.
fn rules(src: &str, sel: &str) -> String {
    let head = format!("\n{sel} {{");
    let mut out = String::new();
    let mut k = 0;
    while let Some(o) = src[k..].find(&head) {
        let i = k + o + head.len();
        let j = src[i..].find('}').unwrap() + i;
        out.push_str(&src[i..j]);
        k = j;
    }
    out
}
/// Declarations of the FIRST rule in `src` whose selector is exactly `sel`.
fn rule(src: &str, sel: &str) -> String {
    let head = format!("\n{sel} {{");
    let i = src.find(&head).unwrap_or_else(|| panic!("rule `{sel}` not in the #641 block")) + head.len();
    let j = src[i..].find('}').unwrap() + i;
    src[i..j].to_string()
}

#[test]
fn i641_card_variables_exist_with_the_mockup_values() {
    let d = deco();
    let b = rule(&d, "body");
    for v in ["--os-deco-gap: 8px;", "--os-deco-radius: 12px;",
              "--os-deco-window: var(--bg-sidebar);", "--os-deco-card: var(--bg-base);"] {
        assert!(b.contains(v), "#641: body must define `{v}`; got {b}");
    }
    // the two mixes live in the THEME TOKENS block (#678, lint-themes), once, and the #641 body does not redefine them
    let tb = rules(&tokens(), "body");
    assert!(tb.contains("--os-deco-strip: color-mix(in srgb, var(--os-deco-card) var(--os-deco-strip-mix), var(--os-deco-window));"),
            "#641: THEME TOKENS body must define the strip mix; got {tb}");
    assert!(tb.contains("--os-deco-ribbon: color-mix(in srgb, var(--bg-ribbon) var(--os-deco-ribbon-mix), black)"),
            "#641: the ribbon grey is derived from the theme ribbon, not a literal: {tb}");
    for p in ["--os-deco-strip:", "--os-deco-ribbon:"] {
        assert!(!b.contains(p), "#641: body redefines {p} after the THEME TOKENS block: {b}");
        assert_eq!(tb.matches(p).count(), 1, "#641: {p} defined once in THEME TOKENS body");
    }
}

#[test]
fn i641_panes_are_rounded_cards_inset_by_the_gap() {
    let d = deco();
    let m = rule(&d, "#main");
    assert!(m.contains("padding: var(--os-deco-gap)") && m.contains("background-color: var(--os-deco-window)"),
            "#641: #main = the flat window background, padded by the gap: {m}");
    let p = rule(&d, ".pane");
    assert!(p.contains("border-radius: var(--os-deco-radius)") && p.contains("overflow: hidden")
            && p.contains("background-color: var(--os-deco-card)"), "#641: .pane = the rounded card: {p}");
    assert!(rule(&d, ".divider").contains("flex-basis: max(var(--os-deco-gap), 6px)"),
            "#641: the split divider IS the gap (same gap between panes as around them), never below the 6px drag track");
    assert!(rule(&d, "#rdiv").contains("margin-inline-start: calc(-1 * min(6px, var(--os-deco-gap)))"),
            "#641: #rdiv overlaps #main's end padding, so card-to-right-sidebar = the gap, not gap + 6px");
    assert!(rule(&d, ".newtabbtn").contains("padding: 5px"),
            "#641: the + is a 24px target (14px icon + 2 x 5px), like the other icon buttons");
    assert!(rule(&d, ".divider:not(:hover):not(:active)").contains("background-color: transparent"),
            "#641: no divider line between panes");
    assert!(rule(&d, "#rdiv:not(:hover):not(:active)").contains("background-color: transparent"),
            "#641: no divider line next to the right sidebar");
    assert!(rule(&d, "#ribbon").contains("var(--os-deco-ribbon)"), "#641: ribbon = its own grey");
    let a = rule(&d, ".tab.active");
    assert!(a.contains("var(--tab-background-active)") && a.contains("var(--os-deco-tab-radius) var(--os-deco-tab-radius) 0 0"),
            "#641: the active tab = the card surface with a rounded top: {a}");
}

#[test]
fn i641_negative_no_colour_literal_in_the_decoration_block() {
    let d = deco();
    let code: String = {
        // drop comments
        let mut out = String::new();
        let mut rest = d.as_str();
        while let Some(i) = rest.find("/*") {
            out.push_str(&rest[..i]);
            rest = &rest[i + 2..];
            rest = &rest[rest.find("*/").map(|j| j + 2).unwrap_or(rest.len())..];
        }
        out.push_str(rest);
        out
    };
    for bad in ["#", "rgb(", "rgba(", "hsl(", "hsla("] {
        // `#ribbon`, `#main`, `#rdiv`, `#side`, `#rside`, `#vbar`, `#vswitch`, `#sgear`, `#wframe` are id selectors, not colours
        let hits: Vec<&str> = code.match_indices(bad).map(|(i, _)| &code[i..(i + 12).min(code.len())])
            .filter(|s| !(s.starts_with("#ribbon") || s.starts_with("#main") || s.starts_with("#rdiv") || s.starts_with("#side") || s.starts_with("#rside")
                     || s.starts_with("#vbar") || s.starts_with("#vswitch") || s.starts_with("#sgear") || s.starts_with("#wframe")))
            .collect();
        assert!(hits.is_empty(), "#641: colour literal `{bad}` in the decoration block: {hits:?}");
    }
}

#[test]
fn i641_plus_button_is_appended_after_the_last_tab_of_every_strip() {
    let src = ui("main.js");
    let rt = func(&src, "renderTabs");
    let at = rt.find("g.tabsEl.appendChild(newTabBtn(g))").expect("#641: renderTabs must append the + button");
    let last_tab = rt.rfind("g.tabsEl.appendChild(d)").unwrap();
    assert!(at > last_tab, "#641: the + comes AFTER the last tab (and the empty leaf's tab)");
    // the free-strip census (R37) measures past the + so a harness never double-clicks it
    assert!(src.contains(r#"el.querySelectorAll(".tab, .newtabbtn")"#), "#641: [hdr:] free space starts after the +");
}

#[test]
fn i641_plus_button_creates_a_new_note_in_a_new_tab_of_its_pane() {
    let src = ui("main.js");
    let c = javascriptcore::Context::new();
    c.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    c.evaluate(r#"
      var LOG = [];
      var I18N = { m: function (s) { return "m:" + s; }, err: function (e) { return String((e && e.message) || e); } };
      function lucideSvg(n) { return "<svg data-lucide='" + n + "'></svg>"; }
      function focusGroup(g) { LOG.push("focus:" + g.id); }
      function cmdNewNote() { LOG.push("newnote"); }
      var document = { createElement: function (t) {
        return { tagName: t, attrs: {}, setAttribute: function (k, v) { this.attrs[k] = v; } };
      } };
    "#);
    if let Some(e) = c.exception() { panic!("prelude: {}", e.to_str()); }
    c.evaluate(&func(&src, "newTabBtn"));
    if let Some(e) = c.exception() { panic!("newTabBtn: {}", e.to_str()); }
    let ev = |js: &str| -> String {
        let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
        if let Some(e) = c.exception() { panic!("{js}: threw {}", e.to_str()); }
        v
    };
    ev("var B = newTabBtn({ id: 7 }); var S = 0; var E = { stopPropagation: function () { S++; } };");
    assert_eq!(ev("B.tagName + '|' + B.className + '|' + B.type"), "button|newtabbtn|button");
    assert_eq!(ev("B.title + '|' + B.attrs['aria-label']"), "m:New note|m:New note", "#641: localized title/label");
    assert!(ev("B.innerHTML").contains("data-lucide='plus'"), "#641: the + glyph is Lucide plus");
    ev("B.onclick(E)");
    assert_eq!(ev("LOG.join(',')"), "focus:7,newnote", "#641: + focuses ITS pane, then New note (new tab)");
    assert_eq!(ev("S"), "1", "#641: the click does not bubble into the strip");
    ev("B.ondblclick(E)");
    assert_eq!(ev("S"), "2", "#641: a double click never reaches the #142 tab rename");
    // and cmdNewNote really opens a NEW tab (push + activate), not a replace
    let nn = func(&src, "cmdNewNote");
    assert!(nn.contains("g.tabs.push(mkTab(name))") && nn.contains("g.active = g.tabs.length - 1"),
            "#641: cmdNewNote = a new note in a NEW tab");
}

#[test]
fn i641_narrow_cards_wrap_the_actions_before_the_tab_titles_collapse() {
    // m1 side by side: the "+" sits inside .tabs and the gap narrows each card, so the stock #397 48px wrap
    // threshold left two 233px cards on one row with one-letter titles. The card raises it (R33 row excluded).
    let d = deco();
    let r = rule(&d, ".tabbar:not(.wfinset) > .tabs");
    assert!(r.contains("min-width: min(160px, 100%)"), "#641: actions wrap once tabs + \"+\" get < 160px: {r}");
}

#[test]
fn i641_flat_theme_window_steps_off_the_card() {
    // Solarized (and any theme with --background-secondary = --background-primary) paints card == window:
    // main.js decoFlatCheck measures the two and sets body.os-deco-flat; the window then steps toward black.
    let d = deco();
    // the step itself (two colour mixes) lives in the THEME TOKENS block (#678, lint-themes); the #641 block only consumes it
    let f = rule(&tokens(), "body.os-deco-flat");
    assert!(!d.contains("\nbody.os-deco-flat {"), "#641 flat: a second body.os-deco-flat step in the #641 block");
    assert!(f.contains("--os-deco-window: color-mix(in srgb, var(--bg-sidebar) var(--os-deco-flat-mix), black)"),
            "#641 flat: the window is the theme sidebar surface stepped toward black: {f}");
    assert!(f.contains("--os-deco-ribbon: color-mix(in srgb, var(--os-deco-window) var(--os-deco-ribbon-mix), black)"),
            "#641 flat: the ribbon stays the darkest grey: {f}");
    assert!(rule(&d, "body.os-deco-flat :is(#side, #rside)").contains("background-color: var(--os-deco-window)"),
            "#641 flat: the file browser and right sidebar follow the window");
    assert!(rule(&d, "body.os-deco-flat #wframe").contains("background: var(--titlebar-bg, var(--os-deco-window))"),
            "#641 flat: the window controls block follows the stepped window, no lighter patch top right");
    assert!(rule(&d, "body").contains("--os-deco-flat-mix: 80%;"), "#641 flat: dark step 80%");
    let src = ui("main.js");
    let chk = func(&src, "decoFlatCheck");
    for w in ["var(--bg-sidebar)", "var(--bg-base)", "< DECO_FLAT_MIN", r#"classList.toggle("os-deco-flat", flat)"#] {
        assert!(chk.contains(w), "#641 flat: decoFlatCheck must contain `{w}`: {chk}");
    }
    assert!(src.contains("const DECO_FLAT_MIN = 3;"), "#641 flat: the threshold the harness check also uses");
    let wt = func(&src, "decoFlatWatch");
    for w in ["\"data-vtheme\"", "document.head", "requestAnimationFrame", "decoFlatCheck()"] {
        assert!(wt.contains(w), "#641 flat: decoFlatWatch must contain `{w}`: {wt}");
    }
    assert!(src.contains("if (document.body) decoFlatWatch();"), "#641 flat: the watch is installed at load");
}

#[test]
fn i641_vault_footer_is_a_roomy_row_without_separator() {
    let d = deco();
    let v = rule(&d, "#vbar");
    assert!(v.contains("height: 48px") && v.contains("border-top: 0") && v.contains("padding-inline: 8px"),
            "#641 footer: 48px row, no separator, gear right edge = the tree rows' right edge: {v}");
    assert!(rule(&d, "#sgear").contains("margin-inline-end: 0"), "#641 footer: the gear sits on the bar's 8px inset");
}

#[test]
fn i641_narrow_strips_hide_the_actions_instead_of_wrapping() {
    // operator, PR #642 comment 7907860649: "if the icons are wrapping - just hide edit/read and dot dot dot".
    let d = deco();
    assert!(rule(&d, ".tabbar:not(.wfinset)").contains("container: os-strip / inline-size"),
            "#641: the plain strip is the size container the hide rule queries");
    let i = d.find("@container os-strip (max-width: 275.98px) {").expect("#641: hide below nav 48 + tabs 160 + toggle 36 + more 32");
    let body = &d[i..i + d[i..].find("\n}").unwrap()];
    assert!(body.contains(".tabbar:not(.wfinset) > :is(.modebtn, .morebtn) { display: none }"),
            "#641: the read/edit toggle and the ... are hidden, not wrapped: {body}");
}

#[test]
fn i642_fold_guide_is_one_themed_line_per_open_folder() {
    // operator, PR #642 comment 7908333150: "for the folding use a proper class and use a color that blends well with the theme".
    let css = ui("style.css");
    assert!(!css.contains(".trow .tg::before"), "#642: no per-row guide segment painted in the fixed --rule-faint grey");
    let g = rule(&css, ".tree-children::before");
    assert!(g.contains("background: var(--nav-indentation-guide-color, var(--indentation-guide-color))"),
            "#642: the guide takes the theme's own nav guide colour, else the faint mono guide: {g}");
    assert!(g.contains("calc(var(--nav-item-children-padding-start, 0px) + 19px + var(--tree-depth, 0) * 14px)"),
            "#642: the guide sits under the folder chevron centre (8 + 4 + depth x 14 + 7): {g}");
    assert!(rule(&css, ".tree-children").contains("position: relative"), "#642: the children box anchors its guide");
    let js = ui("main.js");
    assert!(js.contains(r#"kids.className = "tkids tree-children" + (open ? "" : " collapsed");"#)
            && js.contains(r#"kids.style.setProperty("--tree-depth", depth);"#),
            "#642: every folder's children box carries the guide class and its depth");
}

#[test]
fn i641_right_closed_window_controls_sit_in_the_card_strip() {
    // operator, issue #641 comment 7917005236 (mock "Right sidebar closed"): with the RIGHT sidebar closed the
    // window controls are part of the top-right card's tab strip (same row as the tabs and the "+", on the card,
    // its rounded corner visible), not a 140x32 window-coloured block at the window corner over the gap.
    let d = deco();
    let sel = "html:not(.pk-on) .app-container:has(.tabbar.wfinset) > #wframe";
    let w = rule(&d, sel);
    for want in ["top: var(--os-deco-gap)", "right: var(--os-deco-gap)", "height: var(--header-height, 32px)",
                 "background: transparent", "border-top-right-radius: var(--os-deco-radius)", "overflow: hidden"] {
        assert!(w.contains(want), "#641 right closed: #wframe must have `{want}` (inside the card strip): {w}");
    }
    assert!(rule(&d, &format!("{sel} button")).contains("height: 100%"),
            "#641 right closed: the 44px targets fill the strip height (Minimal's 40px strip centres them with the tabs)");
    // only while the right sidebar is CLOSED: the rule keys on a .tabbar carrying the R33 reservation, and
    // placeRToggle puts .wfinset on a pane .tabbar only when !rightOpen (open -> #rtabs, which is no .tabbar)
    assert!(!d.contains(".app-container:has(.wfinset)"), "#641: never key on a bare .wfinset (#rtabs has it while open)");
    let src = ui("main.js");
    let p = func(&src, "placeRToggle");
    assert!(p.contains(r#"const host = rightOpen ? $("rtabs") : (state ? topRight(state.root).pane.querySelector(".tabbar") : null);"#)
            && p.contains(r#"host.classList.add("wfinset")"#),
            "#641 right closed: .tabbar.wfinset exists exactly while the right sidebar is closed: {p}");
    let rt = ui("index.html");
    assert!(!rt.contains("class=\"tabbar wfinset") && !rt.contains("id=\"rtabs\" class=\"tabbar"),
            "#641: #rtabs is not a .tabbar, so the right-open layout keeps today's corner block");
    // the flat-theme corner block (open layout) is unchanged
    assert!(rule(&d, "body.os-deco-flat #wframe").contains("background: var(--titlebar-bg, var(--os-deco-window))"));
}
