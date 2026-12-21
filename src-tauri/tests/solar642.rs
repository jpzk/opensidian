// SPDX-License-Identifier: GPL-3.0-or-later
//! #642 Solarized contrast: the operator gave the EXACT Solarized decoration colours ("A – softer", about 45%
//! less contrast than the generic #641 flat step): dark ribbon #00222b, window / file browser / right sidebar
//! #002630; light ribbon #e6dfce, sidebars #efe8d6. Solarized is a FLAT theme (note surface == sidebar surface),
//! so without them the #641 decoration steps the window toward black by the generic --os-deco-flat-mix and the
//! ribbon by --os-deco-ribbon-mix (ui/style.css body.os-deco-flat). The palette lives in ui/style.css AHEAD of
//! the #641 block (the pinned upstream theme.css cannot change, the #641 block holds no colour literal); one
//! Solarized-scoped rule in the block consumes it. This test pins the exact rgb per role and mode, the card
//! unchanged (the theme's base03 / base3), ribbon < browser < card in L*, the ribbon visibly apart from the
//! browser, and prints CIEDE2000(role, card) new / generic flat step (expected ~0.55, i.e. ~45% less).

use std::path::PathBuf;

fn read(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}
/// Declarations of the FIRST rule in `src` whose selector is exactly `sel` (None if absent).
fn rule(src: &str, sel: &str) -> Option<String> {
    let head = format!("\n{sel} {{");
    let i = src.find(&head)? + head.len();
    let j = src[i..].find('}')? + i;
    Some(src[i..j].to_string())
}
/// Percentage value of custom property `name` in declarations `d`, as a fraction.
fn pct(d: &str, name: &str) -> f64 {
    let i = d.find(&format!("{name}:")).unwrap_or_else(|| panic!("{name} not in `{d}`")) + name.len() + 1;
    let v = d[i..].split([';', '}']).next().unwrap().trim();
    v.strip_suffix('%').unwrap_or_else(|| panic!("{name}: `{v}` is not a percentage")).parse::<f64>().unwrap() / 100.0
}
/// `--NAME: rgb(r, g, b);` from the Solarized theme, as 0..1 sRGB.
fn theme_rgb(css: &str, name: &str) -> [f64; 3] {
    let i = css.find(&format!("{name}: rgb(")).unwrap_or_else(|| panic!("{name} not in Solarized theme.css")) + name.len() + 6;
    let v: Vec<f64> = css[i..i + css[i..].find(')').unwrap()].split(',').map(|s| s.trim().parse::<f64>().unwrap() / 255.0).collect();
    [v[0], v[1], v[2]]
}
fn scale(c: [f64; 3], k: f64) -> [f64; 3] { [c[0] * k, c[1] * k, c[2] * k] }

fn lab(c: [f64; 3]) -> [f64; 3] {
    let lin = |c: f64| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    let (r, g, b) = (lin(c[0]), lin(c[1]), lin(c[2]));
    let x = 0.4124564 * r + 0.3575761 * g + 0.1804375 * b;
    let y = 0.2126729 * r + 0.7151522 * g + 0.0721750 * b;
    let z = 0.0193339 * r + 0.1191920 * g + 0.9503041 * b;
    let f = |t: f64| if t > 216.0 / 24389.0 { t.cbrt() } else { (24389.0 / 27.0 * t + 16.0) / 116.0 };
    let (fx, fy, fz) = (f(x / 0.95047), f(y), f(z / 1.08883));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}
/// CIEDE2000 (Sharma, Wu, Dalal 2005).
fn de2000(p: [f64; 3], q: [f64; 3]) -> f64 {
    use std::f64::consts::PI;
    let ([l1, a1, b1], [l2, a2, b2]) = (p, q);
    let cb = (a1.hypot(b1) + a2.hypot(b2)) / 2.0;
    let g = 0.5 * (1.0 - (cb.powi(7) / (cb.powi(7) + 25f64.powi(7))).sqrt());
    let (a1p, a2p) = ((1.0 + g) * a1, (1.0 + g) * a2);
    let (c1p, c2p) = (a1p.hypot(b1), a2p.hypot(b2));
    let hue = |b: f64, a: f64| { let h = b.atan2(a); if h < 0.0 { h + 2.0 * PI } else { h } };
    let (h1, h2) = (hue(b1, a1p), hue(b2, a2p));
    let mut dh = 0.0;
    if c1p * c2p != 0.0 { dh = h2 - h1; if dh > PI { dh -= 2.0 * PI } else if dh < -PI { dh += 2.0 * PI } }
    let (dl, dc, dhh) = (l2 - l1, c2p - c1p, 2.0 * (c1p * c2p).sqrt() * (dh / 2.0).sin());
    let (lb, cbp) = ((l1 + l2) / 2.0, (c1p + c2p) / 2.0);
    let mut hb = h1 + h2;
    if c1p * c2p != 0.0 {
        hb = if (h1 - h2).abs() > PI { if h1 + h2 < 2.0 * PI { (h1 + h2 + 2.0 * PI) / 2.0 } else { (h1 + h2 - 2.0 * PI) / 2.0 } } else { (h1 + h2) / 2.0 };
    }
    let t = 1.0 - 0.17 * (hb - PI / 6.0).cos() + 0.24 * (2.0 * hb).cos() + 0.32 * (3.0 * hb + PI / 30.0).cos() - 0.20 * (4.0 * hb - 63.0 * PI / 180.0).cos();
    let dth = 30.0 * PI / 180.0 * (-((hb * 180.0 / PI - 275.0) / 25.0).powi(2)).exp();
    let rc = 2.0 * (cbp.powi(7) / (cbp.powi(7) + 25f64.powi(7))).sqrt();
    let sl = 1.0 + 0.015 * (lb - 50.0).powi(2) / (20.0 + (lb - 50.0).powi(2)).sqrt();
    let (sc, sh) = (1.0 + 0.045 * cbp, 1.0 + 0.015 * cbp * t);
    let rt = -(2.0 * dth).sin() * rc;
    ((dl / sl).powi(2) + (dc / sc).powi(2) + (dhh / sh).powi(2) + rt * (dc / sc) * (dhh / sh)).sqrt()
}
fn de(p: [f64; 3], q: [f64; 3]) -> f64 { de2000(lab(p), lab(q)) }

#[test]
fn i642_ciede2000_matches_the_sharma_reference_pairs() {
    for (p, q, want) in [([50.0, 2.6772, -79.7751], [50.0, 0.0, -82.7485], 2.0425),
                         ([50.0, -1.3802, -84.2814], [50.0, 0.0, -82.7485], 1.0000),
                         ([50.0, 2.5, 0.0], [73.0, 25.0, -18.0], 27.1492),
                         ([2.0776, 0.0795, -1.1350], [0.9033, -0.0636, -0.5514], 0.9082)] {
        assert!((de2000(p, q) - want).abs() < 1e-4, "CIEDE2000 {p:?} {q:?} = {} want {want}", de2000(p, q));
    }
}

const PAL: &str = ":root[data-vtheme$=\":Solarized\"] > body";
const SOL: &str = ":root[data-vtheme$=\":Solarized\"] > body.os-deco-flat";
const GEN_LIGHT: &str = "body:where(:root[data-theme=\"light\"] > :not(.theme-dark), .theme-light)";

/// Property names declared in `r`, in order.
fn names(r: &str) -> Vec<&str> {
    r.split(';').filter_map(|x| x.split(':').next()).map(str::trim).filter(|x| !x.is_empty()).collect()
}
/// Value of custom property `name` in declarations `d`.
fn val<'a>(d: &'a str, name: &str) -> &'a str {
    let i = d.find(&format!("{name}:")).unwrap_or_else(|| panic!("{name} not in `{d}`")) + name.len() + 1;
    d[i..].split([';', '}']).next().unwrap().trim()
}
/// `#rrggbb` -> 0..255 channels.
fn hex(v: &str) -> [u8; 3] {
    let h = v.strip_prefix('#').filter(|h| h.len() == 6).unwrap_or_else(|| panic!("`{v}` is not #rrggbb"));
    let c = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap();
    [c(0), c(2), c(4)]
}
fn unit(c: [u8; 3]) -> [f64; 3] { [c[0] as f64 / 255.0, c[1] as f64 / 255.0, c[2] as f64 / 255.0] }

#[test]
fn i642_solarized_surfaces_are_the_operators_exact_colours() {
    let css = read("../ui/style.css");
    let at = css.find("/* ===== #641 NEW DECORATION").expect("#641 block");
    let (pre, d) = (&css[..at], &css[at..]);
    let theme = read("themes/Solarized/theme.css");
    // the palette: ahead of the #641 block, dark = base rule, light = .theme-light, two variables each, nothing else
    let pal = rule(pre, PAL).unwrap_or_else(|| panic!("#642: no Solarized palette `{PAL}` ahead of the #641 block"));
    let sel_l = format!("{PAL}.theme-light");
    let pal_l = rule(pre, &sel_l).unwrap_or_else(|| panic!("#642: no Solarized light palette `{sel_l}`"));
    for (s, r) in [(PAL, &pal), (sel_l.as_str(), &pal_l)] {
        assert_eq!(names(r), ["--os-sol-deco-ribbon", "--os-sol-deco-window"], "#642: `{s}` holds only the two Solarized surfaces: {r}");
    }
    assert!(!pre.contains("Solarized\"] > body.theme-dark"), "#642: dark is the base Solarized palette rule");
    // the #641 block consumes the palette in ONE Solarized-scoped rule: window + ribbon only (backgrounds only, the card untouched)
    let sol = rule(d, SOL).unwrap_or_else(|| panic!("#642: no Solarized rule `{SOL}` in the #641 block"));
    assert_eq!(names(&sol), ["--os-deco-window", "--os-deco-ribbon"], "#642: `{SOL}` sets only the window and the ribbon: {sol}");
    assert_eq!(val(&sol, "--os-deco-window"), "var(--os-sol-deco-window)", "#642: window = the Solarized palette");
    assert_eq!(val(&sol, "--os-deco-ribbon"), "var(--os-sol-deco-ribbon)", "#642: ribbon = the Solarized palette");
    assert!(!d.contains("Solarized\"] > body.os-deco-flat."), "#642: one Solarized rule in the #641 block, no mode variant");
    assert_eq!(d.matches("Solarized\"]").count(), 1, "#642: one Solarized override in the #641 block (one source of truth), no mix override left");
    let gen = rule(d, "body").expect("#641 body variables");
    let gen_l = rule(d, GEN_LIGHT).expect("#641 light mix rule");
    for (mode, card, base, (gw, gr), p, want_r, want_w) in [
        ("dark", theme_rgb(&theme, "--base03"), [0u8, 43, 54], (pct(&gen, "--os-deco-flat-mix"), pct(&gen, "--os-deco-ribbon-mix")),
         &pal, [0u8, 34, 43], [0u8, 38, 48]),
        ("light", theme_rgb(&theme, "--base3"), [253u8, 246, 227], (pct(&gen_l, "--os-deco-flat-mix"), pct(&gen_l, "--os-deco-ribbon-mix")),
         &pal_l, [230u8, 223, 206], [239u8, 232, 214]),
    ] {
        // card unchanged: the theme's note surface, as computed on a334b3c1 / 7e2ba640
        assert_eq!(card, unit(base), "#642 {mode}: card must stay the Solarized note surface {base:?}");
        let (r, w) = (hex(val(p, "--os-sol-deco-ribbon")), hex(val(p, "--os-sol-deco-window")));
        assert_eq!(r, want_r, "#642 {mode}: ribbon must be the operator's exact colour");
        assert_eq!(w, want_w, "#642 {mode}: window / file browser / right sidebar must be the operator's exact colour");
        let (nr, nw) = (unit(r), unit(w));
        // before (a334b3c1, generic flat step): color-mix(in srgb, X p%, black) = X * p; window = card*flat, ribbon = window*ribbon
        let (ow, or) = (scale(card, gw), scale(card, gw * gr));
        let (dw0, dw1, dr0, dr1) = (de(ow, card), de(nw, card), de(or, card), de(nr, card));
        let (kw, kr) = (dw1 / dw0, dr1 / dr0);
        eprintln!("{mode}: sidebar-card dE00 {dw0:.3} -> {dw1:.3} ({kw:.3}x), ribbon-card {dr0:.3} -> {dr1:.3} ({kr:.3}x) vs a334b3c1");
        assert!((0.50..=0.62).contains(&kw), "#642 {mode}: sidebar-vs-card CIEDE2000 {dw0:.3} -> {dw1:.3} = {kw:.3}x, want ~0.55");
        assert!((0.50..=0.62).contains(&kr), "#642 {mode}: ribbon-vs-card CIEDE2000 {dr0:.3} -> {dr1:.3} = {kr:.3}x, want ~0.55");
        // three greys: ribbon < browser < card, strictly, and the ribbon still visibly apart from the browser
        let (lr, lw, lc) = (lab(nr)[0], lab(nw)[0], lab(card)[0]);
        assert!(lr < lw && lw < lc, "#642 {mode}: ribbon {lr:.2} < browser {lw:.2} < card {lc:.2} (L*)");
        assert!(de(nr, nw) >= 1.0, "#642 {mode}: ribbon vs browser dE00 {:.3} < 1 (not distinct)", de(nr, nw));
    }
}

const CHIP_SIDE: &str = ":root[data-vtheme$=\":Solarized\"] > body.os-deco-flat.theme-light :is(#side, #rside)";
const CHIP_BAR: &str = ":root[data-vtheme$=\":Solarized\"] > body.os-deco-flat.theme-light :is(#bar, #bmbar)";

/// The sidebar chips (file-browser toolbar buttons = --bg-surface on #bar/#bmbar, the active sidebar tab =
/// --background-modifier-active-hover, row hover = --nav-item-background-hover) all paint --background-secondary-alt,
/// i.e. the theme's --background-primary-alt (base02 / base2), unless a Solarized rule ahead of the #641 block
/// re-points them. With the operator's light window #efe8d6 base2 is swallowed (dE00 0.71, bare icons on da1322a3):
/// every chip must stay LIGHTER than its sidebar, as before, and clearly apart from it (dE00 >= 2) in both modes;
/// in light at least as far apart as on a334b3c1 (base2 on the generic flat window).
#[test]
fn i642_solarized_sidebar_chips_stay_visible() {
    let css = read("../ui/style.css");
    let at = css.find("/* ===== #641 NEW DECORATION").expect("#641 block");
    let (pre, d) = (&css[..at], &css[at..]);
    let theme = read("themes/Solarized/theme.css");
    assert!(!pre.contains("Solarized\"] > body.os-deco-flat.theme-dark"), "#642: dark chips keep the theme's base02");
    let pal = rule(pre, PAL).expect("dark palette");
    let pal_l = rule(pre, &format!("{PAL}.theme-light")).expect("light palette");
    let gen_l = rule(d, GEN_LIGHT).expect("#641 light mix rule");
    for (mode, prim, alt, p, old_win) in [
        ("dark", theme_rgb(&theme, "--base03"), theme_rgb(&theme, "--base02"), &pal, None),
        ("light", theme_rgb(&theme, "--base3"), theme_rgb(&theme, "--base2"), &pal_l, Some(pct(&gen_l, "--os-deco-flat-mix"))),
    ] {
        let win = unit(hex(val(p, "--os-sol-deco-window")));
        for (name, sel, what) in [("--bg-surface", CHIP_BAR, "file-browser toolbar buttons"),
                                  ("--background-modifier-active-hover", CHIP_SIDE, "active sidebar tab"),
                                  ("--nav-item-background-hover", CHIP_SIDE, "file row hover")] {
            let over = if mode == "light" { rule(pre, sel).filter(|r| r.contains(&format!("{name}:"))) } else { None };
            let chip = match over.as_deref().map(|r| val(r, name)) {
                None => alt,
                Some("var(--background-primary)") => prim,
                Some("var(--background-primary-alt)") => alt,
                Some(v) => panic!("#642 {mode}: {what} `{name}: {v}` must be a Solarized theme surface (no literal)"),
            };
            let (dn, ln, lw) = (de(chip, win), lab(chip)[0], lab(win)[0]);
            eprintln!("{mode}: {what} chip-vs-sidebar dE00 {dn:.3} (L* {ln:.2} vs {lw:.2})");
            assert!(ln > lw, "#642 {mode}: {what} must stay lighter than the sidebar (L* {ln:.2} vs {lw:.2})");
            assert!(dn >= 2.0, "#642 {mode}: {what} vanish into the sidebar: chip-vs-sidebar dE00 {dn:.3} < 2");
            if let Some(gw) = old_win {
                let d0 = de(alt, scale(prim, gw));
                assert!(dn >= d0, "#642 {mode}: {what} chip-vs-sidebar dE00 {dn:.3} < {d0:.3} on a334b3c1");
            }
        }
    }
}
