// SPDX-License-Identifier: GPL-3.0-or-later
//! #275 macOS design adjustments (milestone 097).
//! 1. The macOS app icon is the gray-tile icon: packaging/macos/opensidian-macos.svg rendered to
//!    src-tauri/icons/macos-1024.png (packaging/linux/render-icons.sh), and BOTH macos.yml jobs
//!    that build icon.icns build it from that png, never from the bare Linux icon.png.
//! 2. macOS has its window controls (traffic lights) at the LEFT, so the right-hand window
//!    control strip (#wframe, a 140x32 painted block) and the top row's reservation for it
//!    (.wfinset) are gone under html.os-mac. NEGATIVES pin that Linux/Windows keep both.
//! Source checks; the computed-style (DOM) check under both platform classes runs in WebKit on
//! the macOS runner (macos.yml job chrome-dom, packaging/macos/chrome-dom-check.sh).
use std::path::PathBuf;

fn repo(f: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join(f);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}
/// The declaration block of the FIRST rule whose selector text (at a line start) is exactly `sel`.
fn rule(css: &str, sel: &str) -> String {
    let head = format!("\n{sel} {{");
    let at = css.find(&head).unwrap_or_else(|| panic!("rule `{sel}` not in ui/style.css")) + head.len();
    let end = css[at..].find('}').unwrap_or_else(|| panic!("rule `{sel}` unterminated")) + at;
    css[at..end].to_string()
}

#[test]
fn mac_hides_the_whole_right_window_strip() {
    let css = repo("ui/style.css");
    let r = rule(&css, "html.os-mac #wframe, html.os-mac #wrz");
    assert!(r.contains("display: none"), "#wframe must not render on macOS: {r}");
    // the old rule hid only the buttons and left the painted 140x32 block behind
    assert!(!css.contains("html.os-mac #wframe > button"), "button-only hide is the #275 bug");
    let r = rule(&css, "html.os-mac .tabbar.wfinset");
    assert!(r.contains("padding-right: 0"), "no reserved right-side controls area on macOS: {r}");
    // #580: the right sidebar tab row reserves the controls corner with a float (::before), not padding
    let r = rule(&css, "html.os-mac #rtabs.wfinset::before");
    assert!(r.contains("display: none"), "no reserved right-side controls corner on macOS: {r}");
    assert!(!rule(&css, "#rtabs.wfinset").contains("padding-right"), "#580: padding would reserve 140px on EVERY wrapped row");
    // the left inset for the traffic lights stays
    assert!(rule(&css, "html.os-mac #ribbon").contains("padding-top: 30px"));
    assert!(rule(&css, "html.os-mac #stabs").contains("padding-top: 30px"));
}

#[test]
fn linux_windows_keep_the_strip_and_its_reservation() {
    let css = repo("ui/style.css");
    let w = rule(&css, "#wframe");
    for d in ["position: fixed", "top: 0", "right: 0", "width: 140px", "height: 32px",
              "background: var(--titlebar-bg, var(--os-wframe-bg))"] {
        assert!(w.contains(d), "#wframe lost `{d}`: {w}");
    }
    // #580: the right sidebar tab row WRAPS; only its FIRST row is beside the 140x32 strip, so the
    // reservation is a 134x26 float corner (the strip minus the row's 6px end/top padding), capped at
    // the row width, that the floated tabs flow around (rows 2+ get the full width)
    let r = rule(&css, "#rtabs.wfinset::before");
    for d in ["content: \"\"", "float: right", "width: min(134px, 100%)", "height: 26px"] {
        assert!(r.contains(d), "#rtabs.wfinset::before lost `{d}`: {r}");
    }
    assert!(rule(&css, "#rtabs.wfinset").contains("display: flow-root"), "the row must grow with its wrapped floats");
    assert!(rule(&css, "#rtabs.wfinset > .stab").contains("float: left"));
    assert!(rule(&css, "html[dir=rtl] #rtabs.wfinset::before").contains("display: none"), "RTL: the right sidebar is at the left edge, away from the strip");
    assert!(rule(&css, ".tabbar.wfinset").contains("padding-right: min(140px, 100%)"));
    // every #wframe hide rule is scoped to macOS (html.os-mac) OR a non-opensidian data-frame style
    for l in css.lines().filter(|l| l.contains("#wframe") && l.contains("display: none")) {
        assert!(l.starts_with("html.os-mac ") || l.starts_with("html:not([data-frame=\"opensidian\"]) "),
                "unguarded #wframe hide: {l}");
    }
    let js = repo("ui/main.js");
    assert!(js.contains("const OS_MAC = /Mac/.test(navigator.platform);"));
    assert!(js.contains("if (OS_MAC) document.documentElement.classList.add(\"os-mac\");"));
    // exactly two setters: the platform line above, and the #409 test hook, which sets the class only when
    // main.rs mac_chrome_probe says OPENSIDIAN_MAC_CHROME=1 (a shipped build never sets it). Nothing else.
    let adds: Vec<&str> = js.lines().filter(|l| l.contains("classList.add(\"os-mac\")")).collect();
    assert_eq!(adds.len(), 2, "os-mac setters: {adds:?}");
    assert_eq!(js.matches("classList.add(\"os-mac\")").count(), 2, "one setter per line");
    assert!(adds[0].starts_with("if (OS_MAC) document.documentElement.classList.add(\"os-mac\");"), "{}", adds[0]);
    assert!(adds[1].starts_with("inv(\"mac_chrome_probe\").then(v => { if (v) { document.documentElement.classList.add(\"os-mac\");"), "{}", adds[1]);
    let rs = repo("src-tauri/src/main.rs");
    assert!(rs.contains("fn mac_chrome_probe() -> bool {\n    census::COMPILED && std::env::var(\"OPENSIDIAN_MAC_CHROME\").as_deref() == Ok(\"1\") // census-rel: test-only, never in a release build\n}"),
            "the hook is env-gated (and census-gated: never in a release build) and nothing else");
    let html = repo("ui/index.html");
    for id in ["id=\"wframe\"", "id=\"wf-min\"", "id=\"wf-max\"", "id=\"wf-close\""] {
        assert!(html.contains(id), "index.html lost {id}");
    }
}

#[test]
fn macos_icns_is_built_from_the_gray_tile_icon() {
    let y = repo(".github/workflows/macos.yml");
    assert_eq!(y.matches("ICON=src-tauri/icons/macos-1024.png").count(), 2, "both icns builds");
    assert_eq!(y.matches("iconutil -c icns \"$IS\"").count(), 2);
    assert!(!y.contains("src-tauri/icons/icon.png --out"), "icns must not come from the Linux icon");
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("icons/macos-1024.png");
    let b = std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    assert_eq!(&b[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&b[12..16], b"IHDR");
    let be = |o: usize| u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    assert_eq!((be(16), be(20)), (1024, 1024), "1024x1024");
    assert_eq!((b[24], b[25]), (8, 6), "8-bit RGBA (transparent margin around the tile)");
    let svg = repo("packaging/macos/opensidian-macos.svg");
    assert!(svg.contains("viewBox=\"0 0 1024 1024\""));
    assert!(svg.contains("<path fill=\"#0a0a0a\" d=\"M382.80,100.00 L641.20,100.00"), "unfiltered tile = the touch icon's background");
    assert_eq!(svg.matches("d=\"M382.80,100.00 L641.20,100.00").count(), 2, "824 tile at 100px margin + its shadow copy");
    let sh = repo("packaging/linux/render-icons.sh");
    assert!(sh.contains("-o /r/src-tauri/icons/macos-1024.png /r/packaging/macos/opensidian-macos.svg"));
}

/// #275 "launched app image": tauri (built without `custom-protocol`, so `cfg(dev)`) swaps the
/// running app's Dock image for the bare icons/icon.png on Ready; main.rs's own Ready handler,
/// which runs after it, puts the gray-tile 1024 png back. macOS-only (cfg-guarded).
#[test]
fn mac_dock_image_is_the_gray_tile_icon() {
    let m = repo("src-tauri/src/macos.rs");
    assert!(m.contains("pub const DOCK_ICON_PNG: &[u8] = include_bytes!(\"../icons/macos-1024.png\");"));
    assert!(m.contains("setApplicationIconImage: &*img"));
    let main = repo("src-tauri/src/main.rs");
    let at = main.find("if let tauri::RunEvent::Ready = &_ev {").expect("Ready handler");
    assert!(main[..at].trim_end().ends_with("#[cfg(target_os = \"macos\")]"), "Dock icon must be macOS-only");
    assert!(main[at..at + 200].contains("macos::dock_icon(macos::DOCK_ICON_PNG)"));
    let png = std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("icons/macos-1024.png")).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 1024);
    assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 1024);
}
