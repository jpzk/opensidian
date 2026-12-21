// SPDX-License-Identifier: GPL-3.0-or-later
/*! R30 — the settings row DATA TABLE, desktop side.

The table (structure.tsv / nav.tsv, BACKED, ACTIONS, the overlay rows) and the
vault config rules (`vcfg`) moved to opensidian-core `settings` (wasm goal item
11) so the web build serves the same model; they are re-exported here, so every
`settings::` path is unchanged. What stays: this platform's `OVERLAY` (the
running version, the plugin API literal, the Linux-only Window corners row, the
Keychain pane), the memoised `rows()` / `nav()` / `model()`, the fd-based vault
config I/O (`vcfg_in`) and the `settings_model` command. The tests below walk
the model this build ships.
*/

use std::sync::OnceLock;

pub use opensidian_core::settings::*;

/// the General pane's top row: Opensidian's version where stock shows its own
pub const VERSION_LABEL: &str = concat!("Version ", env!("CARGO_PKG_VERSION"));
/// the plugin API row, inserted right under the version row
pub const API_LABEL: &str = concat!("Plugin API version ", crate::compat_app_version!());
/// rows the #439 overlay adds to the model on this platform (1 on Linux, 0 elsewhere)
pub const WC_ROW: usize = if cfg!(target_os = "linux") { 1 } else { 0 };
/// this build's part of the model (core settings::Overlay)
pub const OVERLAY: Overlay = Overlay {
    version_label: VERSION_LABEL,
    version_desc: VERSION_DESC,
    api_label: Some(API_LABEL),
    window_corners: WC_ROW == 1,
    keychain: true,
    auto_updates: true,
};

pub fn rows() -> &'static [Row] {
    static ROWS: OnceLock<Vec<Row>> = OnceLock::new();
    ROWS.get_or_init(|| parse_rows(&OVERLAY))
}

pub fn nav() -> &'static [NavEntry] {
    static NAV: OnceLock<Vec<NavEntry>> = OnceLock::new();
    NAV.get_or_init(|| parse_nav(&OVERLAY))
}

pub fn model() -> Model {
    model_of(nav(), rows())
}

/// the whole file as an object; absent / empty = {}; a legacy core-plugins.json array = core_from_array;
/// unparsable / any other non-object = Err (never replaced) — core vcfg_parse on the vaultfs read
fn vcfg_load(root: &std::path::Path, rel: &str) -> Result<serde_json::Value, String> {
    // #250 (audit F-3): the vaultfs fd read — no symlink at any component, no
    // FIFO / device, regular file by fstat, the 1 MiB cap on the opened fd
    let cur = match crate::vaultfs::read_string(root, std::path::Path::new(rel), 1 << 20) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) if e.kind() == std::io::ErrorKind::FileTooLarge => return Err(format!("{rel} is over 1 MiB — refusing it")),
        Err(e) => return Err(format!("{rel}: {e}")),
    };
    vcfg_parse(rel, &cur)
}

pub fn vcfg_in(root: &std::path::Path, req: &VaultCfg) -> Result<serde_json::Value, String> {
    let rel = vcfg_rel(&req.file)?;
    let Some(p) = vcfg_patch(req)? else {
        // a read never fails the caller: an unreadable file reads as {} (defaults), the write refuses it
        return Ok(vcfg_load(root, rel).unwrap_or_else(|_| serde_json::json!({})));
    };
    let cur = vcfg_load(root, rel)?;
    let (v, body) = vcfg_merge(cur, p)?;
    crate::vaultfs::mkdir_p(root, std::path::Path::new(".obsidian")).map_err(|e| e.to_string())?;
    crate::vaultfs::write_atomic(root, std::path::Path::new(rel), body.as_bytes()).map_err(|e| e.to_string())?;
    Ok(v)
}

/// the whole table, for the frontend. Cheap (parse is memoised); the pane is
/// still built lazily per tab in ui/main.js — see the 100 ms first-paint rule.
/// With `vcfg` (goal cvf-board): one vault config read / merge instead, see VaultCfg.
#[tauri::command]
pub(crate) fn settings_model(v: tauri::State<crate::Vault>, vcfg: Option<VaultCfg>) -> Result<serde_json::Value, String> {
    match vcfg {
        None => serde_json::to_value(model()).map_err(|e| e.to_string()),
        Some(req) => {
            let root = crate::cur_vault(&v).ok_or("no vault open")?;
            let out = vcfg_in(&root, &req)?;
            if req.patch.is_some() {
                // File recovery: interval / history length / the plugin switch take effect now
                crate::filehist_cfg_written(&root, &req.file);
            }
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_shape_is_exactly_seven_columns() {
        let data: Vec<&str> = STRUCTURE_TSV
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .collect();
        for l in &data {
            assert_eq!(l.split('\t').count(), 7, "not 7 columns: {l}");
        }
        // the transcript itself is still Obsidian's 105 rows (the oracle is untouched);
        // the model drops exactly the plugin panes' rows and nothing else (goal/noplugins)
        assert_eq!(data.len(), 105, "the Obsidian recon transcript changed — it is the oracle, keep it");
        let dropped = data.iter().filter(|l| REMOVED_TABS.contains(&l.split('\t').next().unwrap_or(""))).count();
        assert_eq!(dropped, 34, "31 Core plugins rows + 3 Community plugins rows");
        // and the General overlay (goal/settings-general): -2 dropped rows, +1 plugin API row
        let removed = data.iter().filter(|l| { let f: Vec<&str> = l.split('\t').collect(); REMOVED_ROWS.iter().any(|(t, r)| *t == f[0] && *r == f[2]) }).count();
        assert_eq!(removed, REMOVED_ROWS.len(), "a REMOVED_ROWS entry names no transcript row");
        // + the #439 Window corners overlay row (Linux only, WC_ROW) + the #538 Cursor style overlay row
        assert_eq!(data.len() - dropped - removed + 1 + WC_ROW + 1, rows().len(), "a transcript line was silently dropped");
        assert_eq!(rows().len(), 71 + WC_ROW, "row count changed — update R30 and the smoke census");
    }

    #[test]
    fn every_control_word_is_known() {
        for l in STRUCTURE_TSV.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
            let w = l.split('\t').nth(4).unwrap_or("");
            assert!(Control::parse(w).is_some(), "unknown control {w:?} in: {l}");
        }
    }

    /* THE invariant of feedback #19 (brief section 1). Both directions:
       enabled => names a key that really exists; no key => renders disabled. */
    #[test]
    fn enabled_iff_backed_by_a_real_key() {
        for r in rows() {
            if let Some(a) = r.action {
                // an ACTION row: enabled because the UI runs a real handler for it
                assert!(r.key.is_none(), "row {}/{} has both a key and an action", r.tab, r.label);
                assert!(ACTIONS.iter().any(|(_, _, x)| *x == a), "row {}/{} names unknown action {a:?}", r.tab, r.label);
                assert!(r.enabled, "action row {}/{} is not enabled", r.tab, r.label);
                continue;
            }
            match r.key {
                Some(k) => {
                    assert!(
                        CONFIG_KEYS.contains(&k) || VAULT_KEYS.contains(&k) || APP_KEYS.contains(&k),
                        "row {}/{} is enabled on key {:?}, which is not a real config key",
                        r.tab,
                        r.label,
                        k
                    );
                    assert!(r.enabled, "row {}/{} has a key but is not enabled", r.tab, r.label);
                }
                None => assert!(
                    !r.enabled,
                    "row {}/{} is ENABLED with no config key behind it — either wire it or grey it",
                    r.tab,
                    r.label
                ),
            }
        }
        let enabled = rows().iter().filter(|r| r.enabled).count();
        // 6 -> 5 (themeone item 7 / C1): the palette dropdown on Appearance >
        // "Current community themes" is DELETED, so BACKED no longer names
        // that row and it renders the way every other unimplemented row does.
        // The pane publishes exactly one theme control ("Themes"). Recorded in
        // docs/goal/themeone progress.md as R30 requires.
        // 5 -> 6 (goal/linebreak REQ-1): Editor > "Strict line breaks" is backed
        // by app.json strictLineBreaks. Recorded in goal/linebreak progress.md.
        // 6 -> 7 (goal fontwheel, rebased onto linebreak): Appearance > "Quick font size adjustment" is
        // live on baseFontSizeAction (recon.md REQ-1), recorded in
        // /workspace/goal/fontwheel/progress.md as R30 requires.
        // 7 -> 11 (goal fontset): Interface / Text / Monospace font + Font size are
        // live (docs/fontset/recon.md REQ-1, REQ-16), recorded in
        // /workspace/goal/fonts/progress.md as R30 requires.
        // 11 -> 12 (goal settings-general): General > Help is an ACTION row that
        // opens https://www.opensidian.org, recorded in /workspace/goal/settings-general/progress.md.
        // 12 -> 13 (goal settings-general): the General top row's "Check for updates" is an
        // ACTION row (updates.rs: signed GitHub release check), same progress.md.
        // 13 -> 14 (issue #119): Editor > "Properties in document" is live on app.json
        // propertiesInDocument, recorded in /workspace/goal/i119-props/progress.md.
        // 14 -> 15 (issue #220): General > "Language" is live on ~/.opensidian.json "language",
        // recorded in /workspace/goal/i220-i18n/progress.md.
        // 15 -> 16 (issue #416): Appearance > "Accent color" is live on appearance.json
        // accentColor, recorded in /workspace/goal/acc416/progress.md.
        // 16 -> 17 on Linux (issue #439): Appearance > "Window corners" (Opensidian-only overlay row,
        // Linux only) is live on appearance.json opensidianWindowCorners, recorded in
        // /workspace/goal/win439/progress.md.
        // 17 -> 18 (goal update-check): General > "Check for updates automatically" (formerly the
        // keyless "Automatic updates" stock row) is live on ~/.opensidian.json updateAuto,
        // recorded in /workspace/goal/update-check/progress.md.
        // 18 -> 19 on Linux, 17 -> 18 elsewhere (issue #538): Appearance > Font "Cursor style"
        // (Opensidian-only overlay row, all platforms) is live on appearance.json
        // opensidianCaretStyle, recorded in /workspace/goal/caret-style/progress.md.
        // 19 -> 20 on Linux, 18 -> 19 elsewhere (goal fold-heading): Editor > "Fold heading" is live on
        // app.json foldHeading (default on); "Fold indent" stays keyless. Recorded in
        // /workspace/goal/fold-heading/progress.md.
        // 20 -> 21 on Linux, 19 -> 20 elsewhere (issue #643): Appearance > "Base color scheme" is live
        // on ~/.opensidian.json "theme" (Adapt to system / Light / Dark). Recorded in
        // /workspace/goal/i643/progress.md.
        assert_eq!(enabled, 20 + WC_ROW, "enabled-row count changed — say why in progress.md (R30)");
    }

    /// issue #643: Appearance > "Base color scheme" is live (no longer an inert "Adapt to system"
    /// label) on the global "theme" key, through ui/main.js baseSchemeCtl -> setThemePref
    #[test]
    fn base_color_scheme_row_is_live_on_the_theme_key() {
        let r = rows().iter().find(|r| r.tab == "appearance" && r.label == "Base color scheme").expect("no Base color scheme row");
        assert_eq!((r.control, r.default_shown, r.key, r.enabled), (Control::Dropdown, "Adapt to system", Some("theme"), true));
        assert!(CONFIG_KEYS.contains(&"theme"));
        let ui = include_str!("../../ui/main.js");
        assert!(ui.contains("if (r.key === \"theme\") return baseSchemeCtl();"), "the row's control is baseSchemeCtl");
        assert!(ui.contains("const BASE_SCHEMES = [[\"system\", \"Adapt to system\"], [\"light\", \"Light\"], [\"dark\", \"Dark\"]];"), "stock's three entries, stock's order");
        assert!(ui.contains("setThemePref(k);") && ui.contains("inv(\"set_theme\", { theme: \"system\" })"), "the pick does not reach set_theme");
    }

    /// goal fold-heading (RECON R4): Editor > Display "Fold heading" is live on app.json foldHeading
    /// (toggle, default on) through ui/main.js fhCtl; "Fold indent" stays keyless and disabled
    #[test]
    fn fold_heading_row_is_live_and_fold_indent_stays_a_placeholder() {
        let r = rows().iter().find(|r| r.tab == "editor" && r.label == "Fold heading").expect("no Fold heading row");
        assert_eq!((r.section, r.control, r.default_shown, r.key, r.enabled), (Some("Display"), Control::Toggle, "on", Some("foldHeading"), true));
        assert!(APP_KEYS.contains(&"foldHeading"));
        let i = rows().iter().find(|r| r.tab == "editor" && r.label == "Fold indent").expect("no Fold indent row");
        assert_eq!((i.key, i.enabled), (None, false), "operator: only the fold heading — Fold indent stays a placeholder");
        let ui = include_str!("../../ui/main.js");
        assert!(ui.contains("if (r.key === \"foldHeading\") return fhCtl();"), "the row's control is the live fhCtl toggle");
        assert!(ui.contains("inv(\"set_fold_heading\", { on: want })") && ui.contains("Ed.setFoldHeading(fhOn)"), "fhCtl writes app.json and switches every view live");
    }

    /// issue #538: Appearance > Font carries "Cursor style" right under "Quick font size
    /// adjustment" on every platform (live dropdown, default Default, on the Opensidian-namespaced
    /// appearance.json key); the oracle transcript does not name it
    #[test]
    fn cursor_style_row_is_an_overlay_under_quick_font_size() {
        assert!(!STRUCTURE_TSV.contains(CS_LABEL), "the #538 row must be an overlay, not a transcript edit");
        let a: Vec<&Row> = rows().iter().filter(|r| r.tab == "appearance").collect();
        let i = a.iter().position(|r| r.label == CS_LABEL).expect("no Cursor style row");
        assert_eq!(a[i - 1].label, "Quick font size adjustment", "Cursor style is not right under Quick font size adjustment");
        let r = a[i];
        assert_eq!((r.section, r.control, r.default_shown, r.key, r.enabled), (Some("Font"), Control::Dropdown, "Default", Some("opensidianCaretStyle"), true));
        assert!(VAULT_KEYS.contains(&"opensidianCaretStyle"));
        assert!(!r.desc.to_lowercase().contains("obsidian"), "the description names the reference app");
        assert_eq!(rows().iter().filter(|r| r.label == CS_LABEL).count(), 1, "Cursor style row duplicated");
        assert_eq!(a.len(), 12 + WC_ROW, "Appearance pane rows: 11 transcript + Cursor style (+ Window corners on Linux)");
    }

    /// issue #439: Appearance > Advanced carries "Window corners" right under "Custom app icon" on
    /// Linux (live dropdown, default Round, on the Opensidian-namespaced appearance.json key) and
    /// nowhere else; the oracle transcript does not name it
    #[test]
    fn window_corners_row_is_a_linux_overlay_under_custom_app_icon() {
        assert!(!STRUCTURE_TSV.contains(WC_LABEL), "the #439 row must be an overlay, not a transcript edit");
        let a: Vec<&Row> = rows().iter().filter(|r| r.tab == "appearance").collect();
        let wc = a.iter().position(|r| r.label == WC_LABEL);
        if cfg!(target_os = "linux") {
            let i = wc.expect("no Window corners row on Linux");
            assert_eq!(a[i - 1].label, "Custom app icon", "Window corners is not right under Custom app icon");
            let r = a[i];
            assert_eq!((r.section, r.control, r.default_shown, r.key, r.enabled), (Some("Advanced"), Control::Dropdown, "Round", Some("opensidianWindowCorners"), true));
            assert!(VAULT_KEYS.contains(&"opensidianWindowCorners"));
            assert!(!r.desc.replace("Opensidian", "").to_lowercase().contains("obsidian"), "the description names the reference app");
            assert_eq!(a.len(), 13, "Appearance pane rows: 11 transcript + Cursor style + Window corners");
        } else {
            assert!(wc.is_none(), "the Window corners row is Linux-only (native rounding elsewhere)");
        }
    }

    /// a key is "real" only if main.rs (or updates.rs, which owns the update keys of the
    /// same ~/.opensidian.json through crate::cfg_value) actually reads or writes it
    #[test]
    fn config_keys_are_all_read_or_written_by_main() {
        let src = concat!(include_str!("main.rs"), include_str!("updates.rs"));
        assert_eq!(crate::updates::AUTO_KEY, "updateAuto");
        for k in CONFIG_KEYS {
            assert!(
                src.contains(&format!("[\"{k}\"]")),
                "CONFIG_KEYS names {k:?} but main.rs never touches it"
            );
        }
    }

    /// same bar for the vault-file keys: "backed" means themefs.rs really
    /// reads/writes that key in .obsidian/appearance.json, not that a row
    /// borrowed a plausible name
    #[test]
    fn vault_keys_are_all_touched_by_themefs() {
        let src = include_str!("themefs.rs");
        for k in VAULT_KEYS {
            assert!(
                src.contains(&format!("\"{k}\"")),
                "VAULT_KEYS names {k:?} but themefs.rs never touches it"
            );
        }
    }

    /// the app.json keys: main.rs really reads AND writes each one
    #[test]
    fn app_keys_are_all_touched_by_main() {
        let src = include_str!("main.rs");
        for k in APP_KEYS {
            assert!(
                src.matches(&format!("\"{k}\"")).count() >= 2,
                "APP_KEYS names {k:?} but main.rs does not both read and write it"
            );
        }
    }

    #[test]
    fn every_row_tab_is_reachable_from_the_nav() {
        for r in rows() {
            assert!(
                nav().iter().any(|n| n.id == r.tab),
                "rows exist for tab {:?} but no nav entry opens it",
                r.tab
            );
        }
    }

    #[test]
    fn nav_is_obsidian_order_and_complete() {
        let opts: Vec<&NavEntry> = nav().iter().filter(|n| n.group == "Options").collect();
        // Obsidian 1.13.7 shows 9 Options entries + a Core plugins group of 10;
        // goal/noplugins keeps the first 7 Options entries in Obsidian's order
        assert_eq!(opts.len(), 7, "General..Keychain");
        assert_eq!(opts[0].entry, "General");
        assert_eq!(opts[6].entry, "Keychain");
        let mut seen: Vec<u32> = opts.iter().map(|e| e.order).collect();
        seen.sort_unstable();
        assert_eq!(seen, (1..=7u32).collect::<Vec<u32>>(), "Options order is not 1..7");
        assert_eq!(nav().len(), 7, "nav entry count changed — update the smoke census");
    }

    /// goal/noplugins: no plugin entry, no plugin group heading, no plugin pane
    /// row survives in the model, while the Obsidian oracle still carries all of them
    #[test]
    fn no_plugin_nav_entries_groups_or_rows() {
        for n in nav() {
            assert_eq!(n.group, "Options", "a second nav group {:?} survived (its heading would render)", n.group);
            assert!(!REMOVED_NAV.contains(&n.entry), "plugin nav entry {:?} survived", n.entry);
            assert!(!n.id.starts_with("cp-") && !REMOVED_TABS.contains(&n.id.as_str()), "plugin pane id {:?}", n.id);
            assert!(!n.entry.to_lowercase().contains("plugin"), "nav entry {:?} mentions plugins", n.entry);
        }
        for r in rows() {
            assert!(!REMOVED_TABS.contains(&r.tab), "row {}/{} of a removed pane survived", r.tab, r.label);
        }
        // the oracle is kept, not edited: the removal is this filter, not a recon change
        assert_eq!(NAV_TSV.lines().filter(|l| l.starts_with("Core plugins\t")).count(), 10);
        assert!(NAV_TSV.contains("Options\t9\tCommunity plugins"));
        // nothing live was lost: the 5 enabled rows all sit on kept panes
        assert!(rows().iter().filter(|r| r.enabled).all(|r| nav().iter().any(|n| n.id == r.tab)));
    }

    #[test]
    fn rows_carry_their_recon_shot() {
        for r in rows() {
            assert!(!r.shot.is_empty(), "row {}/{} has no source shot", r.tab, r.label);
            assert!(!r.label.is_empty() && !r.desc.is_empty());
        }
    }

    /// app-i18n: a transcriber note is never shown; the warning colour is a row flag instead
    #[test]
    fn transcriber_notes_are_not_shown_and_warn_rows_are_flagged() {
        let tsv_warn = STRUCTURE_TSV.lines().filter(|l| l.split('\t').nth(3).is_some_and(|d| d.ends_with(DESC_WARN_NOTE))).count();
        assert!(tsv_warn >= 1, "the oracle lost its warning note: DESC_WARN_NOTE no longer matches structure.tsv");
        for r in rows() {
            for note in ["WARNING ORANGE", "(description ", "rendered in"] {
                assert!(!r.desc.contains(note) && !r.label.contains(note), "row {}/{} shows a transcriber note: {:?}", r.tab, r.label, r.desc);
            }
        }
        let rb = rows().iter().find(|r| r.tab == "fileslinks" && r.label == "Rebuild vault cache").expect("Rebuild vault cache row");
        assert!(rb.warn, "Rebuild vault cache lost its warning colour");
        assert!(rb.desc.ends_with("| Learn more"), "{:?}", rb.desc);
        assert_eq!(rows().iter().filter(|r| r.warn).count(), tsv_warn, "warn must be set exactly on the noted rows");
    }

    /// goal/settings-general: the General pane shows Opensidian, not the stock build
    #[test]
    fn general_shows_opensidian_version_and_plugin_api() {
        let g: Vec<&Row> = rows().iter().filter(|r| r.tab == "general").collect();
        assert_eq!(g[0].label, format!("Version {}", env!("CARGO_PKG_VERSION")), "top row is not the Opensidian version");
        assert!(!g[0].desc.contains("1.13") && !g[0].desc.contains("Installer"), "stock installer version leaked: {}", g[0].desc);
        assert_eq!((g[0].action, g[0].enabled, g[0].default_shown), (Some("check_updates"), true, "Check for updates"));
        assert_eq!(g[1].label, format!("Plugin API version {}", crate::plugin_store::COMPAT_APP_VERSION));
        assert_eq!(g[1].label, "Plugin API version 1.14.4");
        assert!(g[1].desc.contains("minAppVersion") && g[1].control == Control::None && !g[1].enabled);
        // goal update-check: the automatic check is a live toggle on "updateAuto", default on,
        // and its description carries the privacy note (anonymous, no telemetry, off = no request)
        assert!(!g.iter().any(|r| r.label == "Automatic updates"), "the stock label promised self-updating");
        let au = g.iter().find(|r| r.label == AUTO_UPDATES_LABEL).expect("Check for updates automatically row");
        assert_eq!((au.control, au.key, au.enabled, au.default_shown), (Control::Toggle, Some("updateAuto"), true, "on"));
        for w in ["api.github.com", "anonymously", "telemetry", "Off: no automatic request"] {
            assert!(au.desc.contains(w), "privacy note lacks {w:?}: {}", au.desc);
        }
        assert!(CONFIG_KEYS.contains(&"updateAuto"));
        let js = include_str!("../../ui/main.js");
        assert!(js.contains("r.key === \"updateAuto\""), "no live control for the updateAuto row");
        for gone in ["Receive early access versions", "Commercial license"] {
            assert!(!g.iter().any(|r| r.label == gone), "{gone} row survived");
        }
        let help = g.iter().find(|r| r.label == "Help").expect("Help row");
        assert_eq!((help.action, help.enabled), (Some("help"), true));
        assert!(help.desc.contains("Opensidian"));
        // issue #220: Language is a live dropdown on the "language" config key
        let lang = g.iter().find(|r| r.label == "Language").expect("Language row");
        assert_eq!((lang.key, lang.enabled, lang.control), (Some("language"), true, Control::Dropdown));
        assert!(CONFIG_KEYS.contains(&"language"));
        for r in &g {
            assert!(!r.label.to_lowercase().contains("obsidian") || r.label.contains("Opensidian"));
            assert!(!r.desc.replace("Opensidian", "").to_lowercase().contains("obsidian"), "{} names the reference app", r.label);
        }
    }

    /// every ACTION the model names has a handler in the UI, and Help's goes to HELP_URL
    #[test]
    fn actions_are_all_handled_by_the_ui() {
        let js = include_str!("../../ui/main.js");
        for (_, _, a) in ACTIONS {
            assert!(js.contains(&format!("  {a}: ")), "ui/main.js SACT has no handler for action {a:?}");
        }
        assert_eq!(HELP_URL, "https://www.opensidian.org");
        assert!(js.contains(&format!("help: () => sOpenExt(\"{HELP_URL}\")")), "SACT.help does not open HELP_URL");
        assert!(js.contains("inv(\"update_check\")"), "SACT.check_updates does not call the update_check command");
    }

    /// issue #416: the backed Accent color row reaches a live control (not the static
    /// "color" transcription that painted "(purple)"), writes through themefs' "accent"
    /// kind, and the data row no longer carries a colour name (docs/accent R1).
    #[test]
    fn accent_row_is_live_and_nameless() {
        let r = rows().into_iter().find(|r| r.tab == "appearance" && r.label == "Accent color").expect("row");
        assert_eq!(r.key, Some("accentColor"));
        assert!(r.enabled && !r.default_shown.contains("purple"), "{:?}", r.default_shown);
        let js = include_str!("../../ui/main.js");
        assert!(js.contains("if (r.key === \"accentColor\") return accCtl();"), "sctl does not dispatch accentColor");
        assert!(js.contains("inv(\"set_font\", { kind: \"accent\""), "accCtl does not write through set_font kind accent");
        assert!(js.contains("i.type = \"color\""), "the swatch is not an <input type=color>");
        assert_eq!(crate::themefs::ACCENT_KIND, ("accent", "accentColor"));
    }

    /* goal cvf-board: canvas.json / core-plugins.json — merge keeps foreign keys, refuses what is not ours,
       never replaces an unparsable file, writes 2-space JSON */
    #[test]
    fn vault_cfg_merges_refuses_and_keeps_foreign_keys() {
        let root = std::env::temp_dir().join(format!("opensidian-vcfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let req = |file: &str, patch: Option<serde_json::Value>| VaultCfg { file: file.into(), patch };
        // absent file reads as {}
        assert_eq!(vcfg_in(&root, &req("canvas", None)).unwrap(), serde_json::json!({}));
        // a write creates .obsidian and the file, 2-space indent
        vcfg_in(&root, &req("canvas", Some(serde_json::json!({"snapToGrid": false, "snapToObjects": true})))).unwrap();
        let body = std::fs::read_to_string(root.join(CANVAS_REL)).unwrap();
        assert!(body.contains("\n  \"snapToGrid\": false"), "not 2-space JSON: {body}");
        // a foreign key written by stock survives our merge
        std::fs::write(root.join(CANVAS_REL), "{\"stockOnly\": 7, \"snapToGrid\": true}").unwrap();
        let v = vcfg_in(&root, &req("canvas", Some(serde_json::json!({"defaultWheelBehavior": "zoom"})))).unwrap();
        assert_eq!(v, serde_json::json!({"stockOnly": 7, "snapToGrid": true, "defaultWheelBehavior": "zoom"}));
        // not our key / wrong type / bad enum value: refused, file untouched
        let before = std::fs::read_to_string(root.join(CANVAS_REL)).unwrap();
        assert!(vcfg_in(&root, &req("canvas", Some(serde_json::json!({"stockOnly": 1})))).is_err());
        assert!(vcfg_in(&root, &req("canvas", Some(serde_json::json!({"snapToGrid": "no"})))).is_err());
        assert!(vcfg_in(&root, &req("canvas", Some(serde_json::json!({"showCardNames": "sometimes"})))).is_err());
        assert!(vcfg_in(&root, &req("canvas", Some(serde_json::json!({"newFileFolderPath": "../out"})))).is_err());
        assert!(vcfg_in(&root, &req("app", Some(serde_json::json!({"canvas": true})))).is_err());
        assert_eq!(std::fs::read_to_string(root.join(CANVAS_REL)).unwrap(), before);
        // core-plugins.json: only our switches, each a bool
        let v = vcfg_in(&root, &req("core-plugins", Some(serde_json::json!({"canvas": false})))).unwrap();
        assert_eq!(v, serde_json::json!({"canvas": false}));
        assert!(vcfg_in(&root, &req("core-plugins", Some(serde_json::json!({"graph": false})))).is_err());
        // #116: the Audio recorder switch merges next to canvas; a non-bool is refused
        let v = vcfg_in(&root, &req("core-plugins", Some(serde_json::json!({"audio-recorder": true})))).unwrap();
        assert_eq!(v, serde_json::json!({"canvas": false, "audio-recorder": true}));
        assert!(vcfg_in(&root, &req("core-plugins", Some(serde_json::json!({"audio-recorder": "on"})))).is_err());
        // goal excal-core: the Excalidraw switch is a bool next to them; no network key lives in a vault file
        let v = vcfg_in(&root, &req("core-plugins", Some(serde_json::json!({"excalidraw": true})))).unwrap();
        assert_eq!(v, serde_json::json!({"canvas": false, "audio-recorder": true, "excalidraw": true}));
        assert!(vcfg_in(&root, &req("core-plugins", Some(serde_json::json!({"excalidraw": "yes"})))).is_err());
        assert!(vcfg_in(&root, &req("excalidraw", Some(serde_json::json!({"allowNetwork": true})))).is_err());
        // goal bases-p2: the Bases switch is a bool too; its remote grant never lives in a vault file
        let v = vcfg_in(&root, &req("core-plugins", Some(serde_json::json!({"os-bases": true})))).unwrap();
        assert_eq!(v["os-bases"], serde_json::json!(true));
        // a stock vault's own "bases": true (stock default) is NOT our switch: refused as an unknown key
        assert!(vcfg_in(&root, &req("core-plugins", Some(serde_json::json!({"bases": true})))).is_err());
        assert!(vcfg_in(&root, &req("core-plugins", Some(serde_json::json!({"os-bases": "on"})))).is_err());
        assert!(vcfg_in(&root, &req("core-plugins", Some(serde_json::json!({"basesNet": true})))).is_err());
        // goal fhmig FR-MIG-05/06: a legacy ARRAY file (older stock) reads as stock reads it — listed = on, a legacy id
        // not listed = off, canvas (newer than the array format) at its default — and a switch writes it as an object
        std::fs::write(root.join(CORE_REL), "[\"file-explorer\",\"outline\"]").unwrap();
        let v = vcfg_in(&root, &req("core-plugins", None)).unwrap();
        assert_eq!((v["file-explorer"].clone(), v["outline"].clone(), v["file-recovery"].clone(), v.get("canvas")), (true.into(), true.into(), false.into(), None));
        assert!(!crate::filehist::plugin_on(&v), "an array without file-recovery = File recovery off (stock)");
        std::fs::write(root.join(CORE_REL), "[\"file-recovery\"]").unwrap();
        assert!(crate::filehist::plugin_on(&vcfg_in(&root, &req("core-plugins", None)).unwrap()));
        std::fs::write(root.join(CORE_REL), "[]").unwrap();
        assert!(!crate::filehist::plugin_on(&vcfg_in(&root, &req("core-plugins", None)).unwrap()), "[] = every legacy plugin off");
        std::fs::write(root.join(CORE_REL), "[\"file-recovery\",\"outline\"]").unwrap();
        let v = vcfg_in(&root, &req("core-plugins", Some(serde_json::json!({"file-recovery": false})))).unwrap();
        let disk: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(root.join(CORE_REL)).unwrap()).unwrap();
        assert_eq!(disk, v);
        assert_eq!((disk["file-recovery"].clone(), disk["outline"].clone(), disk["graph"].clone()), (false.into(), true.into(), false.into()));
        // any other non-object (an array that is not all ids) is still refused, never replaced
        std::fs::write(root.join(CORE_REL), "[1]").unwrap();
        assert!(vcfg_in(&root, &req("core-plugins", Some(serde_json::json!({"canvas": true})))).is_err());
        assert_eq!(std::fs::read_to_string(root.join(CORE_REL)).unwrap(), "[1]");
        assert_eq!(vcfg_in(&root, &req("core-plugins", None)).unwrap(), serde_json::json!({}));
        let _ = std::fs::remove_dir_all(&root);
    }

    /* goal excal-settings: excalidraw.json takes the community plugin's option names with their types, keeps
       foreign keys, and never a network key or a path out of the vault */
    #[test]
    fn vault_cfg_excalidraw_options() {
        let root = std::env::temp_dir().join(format!("opensidian-vcfg-excal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let req = |patch: Option<serde_json::Value>| VaultCfg { file: "excalidraw".into(), patch };
        assert_eq!(vcfg_in(&root, &req(None)).unwrap(), serde_json::json!({}));
        let all = serde_json::json!({
            "showSplashscreen": false, "folder": "Drawings/2026", "templateFilePath": "Excalidraw/Template.excalidraw",
            "drawingFilenamePrefix": "Sketch ", "drawingFilenameDateTime": "YYYY-MM-DD HH.mm.ss", "disableContextMenu": true,
            "matchTheme": false, "matchThemeAlways": false, "matchThemeTrigger": false, "defaultMode": "view-mobile",
            "zoomToFitOnOpen": false, "zoomToFitOnResize": true, "zoomToFitMaxLevel": 0.5, "defaultPenMode": "always",
            "exportEmbedScene": true, "pngExportScale": 2.5, "exportWithBackground": false, "exportWithTheme": false,
        });
        assert_eq!(vcfg_in(&root, &req(Some(all.clone()))).unwrap(), all);
        let disk: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(root.join(EXCAL_REL)).unwrap()).unwrap();
        assert_eq!(disk, all);
        std::fs::write(root.join(EXCAL_REL), "{\"communityOnly\": 1}").unwrap();
        let v = vcfg_in(&root, &req(Some(serde_json::json!({"defaultMode": "zen"})))).unwrap();
        assert_eq!(v, serde_json::json!({"communityOnly": 1, "defaultMode": "zen"}));
        let before = std::fs::read_to_string(root.join(EXCAL_REL)).unwrap();
        for bad in [
            serde_json::json!({"allowNetwork": true}), serde_json::json!({"net": true}), serde_json::json!({"communityOnly": 2}),
            serde_json::json!({"folder": "../out"}), serde_json::json!({"folder": ".obsidian"}), serde_json::json!({"folder": "a\\b"}),
            serde_json::json!({"templateFilePath": "x/../../t.excalidraw"}), serde_json::json!({"drawingFilenamePrefix": "a/b"}),
            serde_json::json!({"drawingFilenameDateTime": "YYYY\nMM"}), serde_json::json!({"drawingFilenamePrefix": "x".repeat(129)}),
            serde_json::json!({"defaultMode": "full"}), serde_json::json!({"defaultPenMode": true}), serde_json::json!({"showSplashscreen": "on"}),
            serde_json::json!({"zoomToFitMaxLevel": 0.4}), serde_json::json!({"zoomToFitMaxLevel": 10.5}), serde_json::json!({"pngExportScale": 0}),
            serde_json::json!({"pngExportScale": 6}), serde_json::json!({"exportWithTheme": 1}),
        ] {
            assert!(vcfg_in(&root, &req(Some(bad.clone()))).is_err(), "accepted {bad}");
        }
        assert_eq!(std::fs::read_to_string(root.join(EXCAL_REL)).unwrap(), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    /* issue #115: daily-notes.json in stock's shape (a file Obsidian wrote round-trips, unknown keys kept),
       core-plugins.json takes "daily-notes" without dropping "canvas", and no folder / template we store can
       point outside the vault */
    #[test]
    fn daily_notes_cfg_is_stock_shaped_and_vault_confined() {
        let root = std::env::temp_dir().join(format!("opensidian-dncfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        let req = |file: &str, patch: Option<serde_json::Value>| VaultCfg { file: file.into(), patch };
        assert_eq!(vcfg_in(&root, &req("daily-notes", None)).unwrap(), serde_json::json!({}));
        // a file written by Obsidian 1.13.7, plus a key a later stock may add
        std::fs::write(root.join(DAILY_REL), "{\n  \"folder\": \"Journal\",\n  \"format\": \"YYYY/MM/YYYY-MM-DD\",\n  \"template\": \"Templates/Daily\",\n  \"autorun\": false,\n  \"futureKey\": [1]\n}").unwrap();
        let v = vcfg_in(&root, &req("daily-notes", None)).unwrap();
        assert_eq!(v["format"], "YYYY/MM/YYYY-MM-DD");
        let v = vcfg_in(&root, &req("daily-notes", Some(serde_json::json!({"autorun": true, "folder": "/Daily/"})))).unwrap();
        assert_eq!(v, serde_json::json!({"folder": "/Daily/", "format": "YYYY/MM/YYYY-MM-DD", "template": "Templates/Daily", "autorun": true, "futureKey": [1]}));
        let before = std::fs::read_to_string(root.join(DAILY_REL)).unwrap();
        for bad in [serde_json::json!({"folder": "../out"}), serde_json::json!({"folder": "a/../../b"}), serde_json::json!({"template": ".obsidian/x"}),
                    serde_json::json!({"folder": "a\\..\\b"}), serde_json::json!({"autorun": "yes"}), serde_json::json!({"format": 7}),
                    serde_json::json!({"format": "a\u{0}b"}), serde_json::json!({"periodic": true})] {
            assert!(vcfg_in(&root, &req("daily-notes", Some(bad.clone()))).is_err(), "accepted {bad}");
        }
        assert_eq!(std::fs::read_to_string(root.join(DAILY_REL)).unwrap(), before, "a refused patch changed the file");
        assert!(vcfg_in(&root, &req("daily-notes", Some(serde_json::json!({"folder": "", "template": "", "format": ""})))).is_ok());
        // core-plugins.json: the daily-notes switch merges in next to canvas and every stock key
        std::fs::write(root.join(CORE_REL), "{\"file-explorer\": true, \"canvas\": true, \"daily-notes\": false}").unwrap();
        let v = vcfg_in(&root, &req("core-plugins", Some(serde_json::json!({"daily-notes": true})))).unwrap();
        assert_eq!(v, serde_json::json!({"file-explorer": true, "canvas": true, "daily-notes": true}));
        assert!(vcfg_in(&root, &req("core-plugins", Some(serde_json::json!({"daily-notes": 1})))).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn vcfg_canvas_location_values() {
        let s = |x: &str| serde_json::json!(x);
        for ok in ["current", "same", "root", "folder"] {
            assert!(vcfg_key_ok("canvas", "newFileLocation", &s(ok)).is_ok(), "{ok}");
        }
        assert!(vcfg_key_ok("canvas", "newFileLocation", &s("elsewhere")).is_err());
        assert!(vcfg_key_ok("canvas", "newFileFolderPath", &s("Projects/Deep")).is_ok());
        assert!(vcfg_key_ok("canvas", "newFileFolderPath", &s("../x")).is_err());
    }

    /// FR-ENTRY-13 / FR-ENTRY-20 / FR-STORE-08: what the File recovery settings field may store, and that a write
    /// merges into the file (unknown keys and untouched raw values kept, 2-space JSON, no trailing newline)
    #[test]
    fn file_recovery_values_follow_the_settings_field() {
        let j = |v: serde_json::Value| v;
        for ok in [j(serde_json::json!(0)), j(serde_json::json!(100)), j(serde_json::json!(0.25)), j(serde_json::json!(1.5))] {
            assert!(vcfg_key_ok("file-recovery", "intervalMinutes", &ok).is_ok(), "interval {ok}");
            assert!(vcfg_key_ok("file-recovery", "keepDays", &ok).is_ok(), "keep {ok}");
        }
        for bad in [j(serde_json::json!(-1)), j(serde_json::json!(-0.5)), j(serde_json::json!("5")), j(serde_json::json!(null)), j(serde_json::json!(1e12))] {
            assert!(vcfg_key_ok("file-recovery", "intervalMinutes", &bad).is_err(), "interval {bad}");
            assert!(vcfg_key_ok("file-recovery", "keepDays", &bad).is_err(), "keep {bad}");
        }
        let root = std::env::temp_dir().join(format!("opensidian-vcfg-fr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        let req = |p: serde_json::Value| VaultCfg { file: "file-recovery".into(), patch: Some(p) };
        vcfg_in(&root, &req(serde_json::json!({"intervalMinutes": 12, "keepDays": 7}))).unwrap();
        assert_eq!(std::fs::read_to_string(root.join(FILE_RECOVERY_REL)).unwrap(), "{\n  \"intervalMinutes\": 12,\n  \"keepDays\": 7\n}");
        vcfg_in(&root, &req(serde_json::json!({"keepDays": 0}))).unwrap();
        assert_eq!(std::fs::read_to_string(root.join(FILE_RECOVERY_REL)).unwrap(), "{\n  \"intervalMinutes\": 12,\n  \"keepDays\": 0\n}");
        std::fs::write(root.join(FILE_RECOVERY_REL), r#"{"intervalMinutes":"abc","keepDays":-3,"foo":1}"#).unwrap();
        let v = vcfg_in(&root, &req(serde_json::json!({"intervalMinutes": 6}))).unwrap();
        assert_eq!(v, serde_json::json!({"intervalMinutes": 6, "keepDays": -3, "foo": 1}));
        // FR-ENTRY-10: hotkeys.json is read as is, never written by a vcfg patch
        let hk = r#"{"file-recovery:open":[{"modifiers":["Alt","Mod","Shift"],"key":"F7"}]}"#;
        std::fs::write(root.join(HOTKEYS_REL), hk).unwrap();
        let rd = vcfg_in(&root, &VaultCfg { file: "hotkeys".into(), patch: None }).unwrap();
        assert_eq!(rd["file-recovery:open"][0]["key"], "F7");
        assert!(vcfg_in(&root, &VaultCfg { file: "hotkeys".into(), patch: Some(serde_json::json!({"x:y": []})) }).is_err());
        assert_eq!(std::fs::read_to_string(root.join(HOTKEYS_REL)).unwrap(), hk);
        let _ = std::fs::remove_dir_all(&root);
    }
}
