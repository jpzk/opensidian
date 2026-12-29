// SPDX-License-Identifier: GPL-3.0-or-later
#[path = "census_strip.rs"]
mod census_strip;
#[path = "frontend_dist.rs"]
mod frontend_dist;

fn main() {
    tauri_build::build();
    census_ui(); // after tauri-build: this TAURI_CONFIG rustc-env is the last word
}

/// census-rel: a build WITHOUT the census (release, no `census` feature — the
/// same cfg as src/census.rs) embeds a copy of ui/ with the census stripped
/// (census_strip.rs) instead of ui/ itself: TAURI_CONFIG, handed to the
/// compiler for tauri::generate_context!, points build.frontendDist at it.
/// Debug builds (dev/devfast, devui) and `--features census` embed ui/ as is.
fn census_ui() {
    println!("cargo:rerun-if-changed=../ui");
    println!("cargo:rerun-if-changed=census_strip.rs");
    println!("cargo:rerun-if-changed=frontend_dist.rs");
    let env = |k: &str| std::env::var_os(k).is_some();
    if env("CARGO_CFG_DEBUG_ASSERTIONS") || env("CARGO_FEATURE_CENSUS") {
        return;
    }
    if std::env::var("TAURI_CONFIG").is_ok_and(|v| !v.trim().is_empty()) {
        panic!("census-rel: TAURI_CONFIG is set, but a release build must point build.frontendDist at the census-stripped ui/ (src-tauri/build.rs); unset it");
    }
    let dir = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("ui-release");
    if out.exists() {
        std::fs::remove_dir_all(&out).unwrap_or_else(|e| panic!("census-rel: {}: {e}", out.display()));
    }
    // ../ui = tauri.conf.json build.frontendDist (main.rs test census_strip_ui_tree pins it)
    if let Err(e) = census_strip::strip_tree(&dir.join("../ui"), &out) {
        panic!("census-rel: census strip of ui/ failed: {e}");
    }
    // #732: a path relative to src-tauri/, never an absolute one: Tauri reads "D:\..." as a URL and embeds nothing
    let real = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|e| panic!("census-rel: {}: {e}", p.display()));
    let utf8 = |p: &std::path::Path| p.to_str().unwrap_or_else(|| panic!("census-rel: {} is not UTF-8", p.display())).to_string();
    let p = frontend_dist::relative(&utf8(&real(&dir)), &utf8(&real(&out))).unwrap_or_else(|e| panic!("census-rel: {e}"));
    assert_eq!(real(&dir.join(&p)), real(&out), "census-rel: frontendDist {p:?} is not the stripped ui/");
    let q: String = p.chars().flat_map(|c| match c { '\\' | '"' => vec!['\\', c], c => vec![c] }).collect();
    println!("cargo:rustc-env=TAURI_CONFIG={{\"build\":{{\"frontendDist\":\"{q}\"}}}}");
}
