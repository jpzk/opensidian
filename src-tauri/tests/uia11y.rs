// SPDX-License-Identifier: GPL-3.0-or-later
//! UI accessibility checks for controls the i18n review flagged: the community
//! plugin gear, the hotkey filter chips and the keychain header. Static source
//! checks, in the same style as tests/filerec_ui.rs: the elements are built by
//! the real UI code, so the shape that makes them operable is asserted here.

use std::path::PathBuf;

fn ui(rel: &str) -> String {
    std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join(rel),
    )
    .unwrap()
}

#[test]
fn plugin_gear_is_a_named_keyboard_button() {
    let s = ui("ui/plugins/settings.js");
    assert!(
        s.contains(r#"g.setAttribute("role", "button"); g.setAttribute("aria-label", opt);"#),
        "the community plugin gear exposes a button role and a localized name"
    );
    assert!(
        s.contains(r#"g.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); showSettingsPage("plg:" + id); } };"#),
        "Enter and Space open the plugin pane from the gear"
    );
}

#[test]
fn hotkey_chips_are_keyboard_toggles() {
    let s = ui("ui/main.js");
    let a = s
        .find("const chip = (k, cls, label) =>")
        .expect("chip helper");
    let body = &s[a..a + s[a..].find("const list = $(\"hklist\")").expect("hklist")];
    for needle in [
        r#"d.setAttribute("role", "button");"#,
        "d.tabIndex = 0;",
        r#"d.setAttribute("aria-pressed", String(hkChip === k));"#,
        r#"d.onkeydown = ev => { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); pick(); } };"#,
    ] {
        assert!(body.contains(needle), "hotkey chips: {needle}");
    }
}

#[test]
fn keychain_controls_have_accessible_names() {
    let s = ui("ui/keychain.js");
    assert!(
        s.contains(r#"add.setAttribute("aria-label", addLabel);"#),
        "the + button names the add-secret action"
    );
    assert!(
        s.contains(r#"find.setAttribute("aria-label", findLabel);"#),
        "the find input keeps a label beyond its placeholder"
    );
}
