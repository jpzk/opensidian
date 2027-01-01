// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! census-gate (issue #30, build-time since census-rel): the window-title census
//! is a TEST/DEV probe, not a user feature.
//!
//! BUILD TIME first: the census is COMPILED only into debug builds
//! (`debug_assertions`: `cargo build`, the dev/devfast profiles the harness
//! uses, devui included) or a build with the non-default cargo feature `census`.
//! A release build (`cargo build --release`, every shipped
//! artefact) has no census: `on()` is a constant `false`, no init script, the
//! test-only probe commands answer "off", and build.rs strips the census code
//! out of the embedded ui/ (build.rs, census_strip.rs; packaging/ci/census-release-check.sh checks a release build).
//!
//! RUNTIME second, inside a census build: it is on only when the process was
//! started with OPENSIDIAN_CENSUS=1, or in a `devui` build (on unless
//! OPENSIDIAN_CENSUS=0). The env is read ONCE (first call, before the window
//! exists) and handed to the page as a frozen, non-configurable
//! `window.__OS_CENSUS === true` by an initialization script, which runs before
//! any page script — ui/census.js turns it into `CENSUS_ON` before main.js.
//! Off: no script is injected, the property is absent, `CENSUS_ON` is false.

/// PURE: is the census compiled for this build kind (debug_assertions, feature `census`)
pub const fn compiled_for(debug: bool, feature: bool) -> bool {
    debug || feature
}

/// true when THIS binary carries the census at all (build time)
pub const COMPILED: bool = compiled_for(cfg!(debug_assertions), cfg!(feature = "census"));

/// the env that turns the census on (`1`), or off in a devui build (`0`)
#[cfg(any(debug_assertions, feature = "census"))]
pub const ENV: &str = "OPENSIDIAN_CENSUS";

/// runs before every page script, on every load of the window
#[cfg(any(debug_assertions, feature = "census"))]
pub const INIT_JS: &str = r#"Object.defineProperty(window,"__OS_CENSUS",{value:true,writable:false,configurable:false,enumerable:false});"#;

#[cfg(any(debug_assertions, feature = "census"))]
static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// PURE: the decision for an env value and the build kind
#[cfg(any(debug_assertions, feature = "census"))]
pub fn decide(v: Option<&str>, devui: bool) -> bool {
    match v {
        Some("1") => true,
        Some("0") => false,
        _ => devui,
    }
}

/// true when this process publishes the census (read once per process)
#[cfg(any(debug_assertions, feature = "census"))]
pub fn on() -> bool {
    *ON.get_or_init(|| {
        let v = std::env::var(ENV).ok();
        let on = decide(v.as_deref(), cfg!(feature = "devui"));
        if on {
            eprintln!("[census] on ({ENV}={})", v.as_deref().unwrap_or("<unset>, devui build"));
        }
        on
    })
}

/// release build without the `census` feature: no census, whatever the env says
#[cfg(not(any(debug_assertions, feature = "census")))]
#[inline(always)]
pub const fn on() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn census_compiled_only_for_debug_or_the_feature() {
        assert!(!compiled_for(false, false), "a release build without the census feature must not carry the census");
        assert!(compiled_for(true, false));
        assert!(compiled_for(false, true));
        assert_eq!(COMPILED, cfg!(debug_assertions) || cfg!(feature = "census"));
    }

    /// `cargo test --release` (no census feature): every entry point is inert —
    /// `on()` is a const fn returning false, the env is never read
    #[cfg(not(any(debug_assertions, feature = "census")))]
    #[test]
    fn census_release_build_is_inert_even_with_the_env() {
        assert!(!COMPILED);
        assert!(!on());
    }

    #[cfg(any(debug_assertions, feature = "census"))]
    #[test]
    fn census_off_unless_opted_in() {
        assert!(!decide(None, false));
        assert!(!decide(Some(""), false));
        assert!(!decide(Some("0"), false));
        assert!(!decide(Some("true"), false), "only the literal 1 opts in");
        assert!(decide(Some("1"), false));
    }

    #[cfg(any(debug_assertions, feature = "census"))]
    #[test]
    fn census_devui_default_on_but_can_be_turned_off() {
        assert!(decide(None, true));
        assert!(decide(Some("1"), true));
        assert!(!decide(Some("0"), true));
    }

    #[cfg(any(debug_assertions, feature = "census"))]
    #[test]
    fn census_init_js_freezes_the_flag() {
        assert!(INIT_JS.contains("__OS_CENSUS"));
        assert!(INIT_JS.contains("writable:false") && INIT_JS.contains("configurable:false"));
    }
}
