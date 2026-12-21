// SPDX-License-Identifier: GPL-3.0-or-later
//! #642 Solarized contrast: the operator asked to reduce the contrast between the sidebars (file browser,
//! right sidebar, ribbon) and the editor card by ~30% in Solarized, light and dark. Solarized is a FLAT
//! theme (note surface == sidebar surface), so the #641 decoration steps the window toward black by the
//! generic --os-deco-flat-mix and the ribbon by --os-deco-ribbon-mix (ui/style.css body.os-deco-flat).
//! This test rebuilds the painted colours from the CSS exactly as `color-mix(in srgb, X p%, black)` does
//! (each sRGB channel scaled by p) and pins, per mode, CIEDE2000(sidebar, card) and CIEDE2000(ribbon,
//! card) at 0.65..0.75 of the generic flat step, the card unchanged, ribbon < browser < card in
//! lightness and the ribbon still visibly apart from the browser.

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

const SOL: &str = ":root[data-vtheme$=\":Solarized\"] > body.os-deco-flat";
const GEN_LIGHT: &str = "body:where(:root[data-theme=\"light\"] > :not(.theme-dark), .theme-light)";

#[test]
fn i642_solarized_sidebars_are_30_percent_closer_to_the_card() {
    let css = read("../ui/style.css");
    let d = &css[css.find("/* ===== #641 NEW DECORATION").expect("#641 block")..];
    let theme = read("themes/Solarized/theme.css");
    let gen = rule(d, "body").expect("#641 body variables");
    let gen_l = rule(d, GEN_LIGHT).expect("#641 light mix rule");
    let sol = rule(d, SOL).unwrap_or_else(|| panic!("#642: no Solarized rule `{SOL}` in the #641 block"));
    let sel_l = format!("{SOL}.theme-light");
    let sol_l = rule(d, &sel_l).unwrap_or_else(|| panic!("#642: no Solarized light rule `{sel_l}`"));
    // backgrounds only: the Solarized rules retune the two step ratios and nothing else (card, borders, text untouched)
    for (s, r) in [(SOL, &sol), (sel_l.as_str(), &sol_l)] {
        let names: Vec<&str> = r.split(';').filter_map(|x| x.split(':').next()).map(str::trim).filter(|x| !x.is_empty()).collect();
        assert_eq!(names, ["--os-deco-flat-mix", "--os-deco-ribbon-mix"], "#642: `{s}` sets only the two step ratios: {r}");
    }
    assert!(!d.contains("Solarized\"] > body.os-deco-flat.theme-dark"), "#642: dark is the base Solarized rule");
    for (mode, card, (gw, gr), (sw, sr)) in [
        ("dark", theme_rgb(&theme, "--base03"), (pct(&gen, "--os-deco-flat-mix"), pct(&gen, "--os-deco-ribbon-mix")),
         (pct(&sol, "--os-deco-flat-mix"), pct(&sol, "--os-deco-ribbon-mix"))),
        ("light", theme_rgb(&theme, "--base3"), (pct(&gen_l, "--os-deco-flat-mix"), pct(&gen_l, "--os-deco-ribbon-mix")),
         (pct(&sol_l, "--os-deco-flat-mix"), pct(&sol_l, "--os-deco-ribbon-mix"))),
    ] {
        // color-mix(in srgb, X p%, black) = X * p per channel; window = card*flat, ribbon = window*ribbon
        let (ow, or) = (scale(card, gw), scale(card, gw * gr));
        let (nw, nr) = (scale(card, sw), scale(card, sw * sr));
        let (dw0, dw1, dr0, dr1) = (de(ow, card), de(nw, card), de(or, card), de(nr, card));
        let (kw, kr) = (dw1 / dw0, dr1 / dr0);
        eprintln!("{mode}: sidebar-card dE00 {dw0:.3} -> {dw1:.3} ({kw:.3}x), ribbon-card {dr0:.3} -> {dr1:.3} ({kr:.3}x)");
        assert!((0.65..=0.75).contains(&kw), "#642 {mode}: sidebar-vs-card CIEDE2000 {dw0:.3} -> {dw1:.3} = {kw:.3}x, want 0.65..0.75");
        assert!((0.65..=0.75).contains(&kr), "#642 {mode}: ribbon-vs-card CIEDE2000 {dr0:.3} -> {dr1:.3} = {kr:.3}x, want 0.65..0.75");
        // three greys: ribbon < browser < card, strictly, and the ribbon still visibly apart from the browser
        let (lr, lw, lc) = (lab(nr)[0], lab(nw)[0], lab(card)[0]);
        assert!(lr < lw && lw < lc, "#642 {mode}: ribbon {lr:.2} < browser {lw:.2} < card {lc:.2} (L*)");
        assert!(de(nr, nw) >= 1.0, "#642 {mode}: ribbon vs browser dE00 {:.3} < 1 (not distinct)", de(nr, nw));
    }
}
