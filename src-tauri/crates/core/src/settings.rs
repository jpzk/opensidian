// SPDX-License-Identifier: GPL-3.0-or-later
/*! R30 — the settings row DATA TABLE.

feedback #19 wants Obsidian's settings structure 1:1, with every control
whose behaviour does not exist rendered consistently disabled. The invariant
that keeps that from rotting is:

```text
a row is ENABLED if and only if it names a config key that really exists.
```

So the rows are DATA, not hand-written HTML. And the data is not hand-written
Rust either: it is a black-box transcript of the settings rows,
`data/settings-layout/structure.tsv`, embedded with `include_str!` and parsed
once. One source of truth for the table we render; editing the
transcript re-renders the pane, and the tests below walk it.

Backing is declared in exactly one place, `BACKED`. Everything absent from it
is keyless, and keyless renders disabled (no tab stop, aria-disabled,
inert) — see ui/main.js. Implementing a setting later = one line here.

Moved from src-tauri settings.rs (wasm goal item 11) so the web build serves the same
model: the platform part (version label, plugin API row, Window corners, Keychain) is an
`Overlay` each front end passes. The vault config files (`vcfg`) are checked, parsed and
merged here on strings; reading and writing them stays with each front end (desktop vaultfs
fd I/O, web the Vault trait).
*/

/// the settings row table itself (data/settings-layout/structure.tsv)
pub const STRUCTURE_TSV: &str = include_str!("../../../data/settings-layout/structure.tsv");
/// the settings left nav, in Obsidian's order
pub const NAV_TSV: &str = include_str!("../../../data/settings-layout/nav.tsv");

/// Keys that really exist in ~/.opensidian.json handling (main.rs cfg_value()).
/// `config_keys_are_all_read_or_written_by_main` pins this list to the source.
/// (themeone item 8: "palette" LEFT this list with its readers — main.rs no
/// longer has a get_palette/set_palette, so the key would fail the test below.
/// A stale key in an existing ~/.opensidian.json is round-tripped, not read.)
pub const CONFIG_KEYS: &[&str] = &["last", "list", "sidebar_w", "rside_tab", "hotkeys", "theme", "zoom", "language", "updateAuto"];

/// (tab, label) -> config key. A row named here is the ONLY kind that renders
/// enabled. Today: the Hotkeys tab, whose filter, scope chips and command rows
/// are live (ui/main.js CMDS + get_hotkeys/set_hotkeys, persisted under
/// "hotkeys"). Nothing else in the pane changes app behaviour yet.
const BACKED: &[(&str, &str, &str)] = &[
    ("hotkeys", "(filter field)", "hotkeys"),
    ("hotkeys", "(scope chips)", "hotkeys"),
    ("hotkeys", "(command rows)", "hotkeys"),
    // themefs R5. Obsidian's Appearance > Themes row IS the active-theme picker —
    // a dropdown showing the painting theme (AnuPpuccin for an empty cssTheme), wired to the
    // vault's own appearance.json "cssTheme" (T1/T2) — so with vault themes
    // real (src-tauri/src/themefs.rs themes_scan/load_theme, the oracle's
    // predicate), the drop-in charter puts that picker back on Obsidian's row.
    // THIS IS NOW THE ONLY THEME CONTROL IN THE PANE (themeone item 7 / C1).
    // The PALETTE axis (goal/theme-1984) used to park a SECOND live dropdown
    // one row down, on "Current community themes" — a recorded delta from
    // Obsidian. It is gone: its colours ship as theme files the row above
    // selects, so that row goes back to Obsidian's inert status line and the
    // pane publishes exactly one theme control. "Base color scheme" one row
    // above is the MODE axis (#643, next entry), not a second theme picker.
    ("appearance", "Themes", "cssTheme"),
    // issue #643: Appearance > "Base color scheme" is live on ~/.opensidian.json "theme"
    // ("system" = Adapt to system, also the absent key | "light" | "dark"; main.rs get_theme /
    // set_theme, CONFIG_KEYS above). Its control is ui/main.js baseSchemeCtl; Adapt to system
    // follows the OS live (src/oscolor.rs on Linux, the webview media query elsewhere).
    ("appearance", "Base color scheme", "theme"),
    // themefs R3. Obsidian's Appearance > CSS snippets row manages the vault's
    // .obsidian/snippets/*.css toggles, persisted in the VAULT's own
    // appearance.json "enabledCssSnippets" array (T3) — a vault file, not a
    // ~/.opensidian.json key, so it lives in VAULT_KEYS below and is really
    // read/written by src-tauri/src/themefs.rs (enabled_snippets /
    // set_snippet_enabled), pinned by `vault_keys_are_all_touched_by_themefs`.
    ("appearance", "CSS snippets", "enabledCssSnippets"),
    // goal/linebreak REQ-1. Obsidian's Editor > Display "Strict line breaks" toggle,
    // wired to the VAULT's .obsidian/app.json "strictLineBreaks" (Obsidian's file and
    // key, default off). main.rs reads it on every reading render and writes it
    // by merge (strict_line_breaks / set_strict_line_breaks); APP_KEYS below.
    ("editor", "Strict line breaks", "strictLineBreaks"),
    // goal fold-heading (RECON R4): Editor > Display "Fold heading", the VAULT's app.json
    // "foldHeading" (main.rs fold_heading_in / set_fold_heading, absent = ON). "Fold indent"
    // one row below stays keyless (operator: only the fold heading); APP_KEYS below.
    ("editor", "Fold heading", "foldHeading"),
    // issue #119: Obsidian's Editor > Display "Properties in document" dropdown (Visible /
    // Hidden / Source), the VAULT's app.json "propertiesInDocument" (main.rs props_mode /
    // set_props_mode, absent = Visible); APP_KEYS below.
    ("editor", "Properties in document", "propertiesInDocument"),
    // goal fontwheel (docs/ctrlzoom/recon.md REQ-1): Obsidian's Appearance > Font
    // "Quick font size adjustment" toggle, the vault's appearance.json
    // "baseFontSizeAction" (themefs::quickfont / set_quickfont; absent = ON,
    // the operator exception REQ-2). Its partner "baseFontSize" is written by
    // the Ctrl+wheel gesture AND (goal fontset) by the "Font size" slider below.
    ("appearance", "Quick font size adjustment", "baseFontSizeAction"),
    // goal fontset (docs/fontset/recon.md REQ-1..21): Obsidian's three font rows open the
    // in-Settings chooser sub-page over the vault's appearance.json font keys
    // (themefs::fonts / set_font), and the Font size slider is live on the SAME
    // "baseFontSize" the Ctrl+wheel gesture writes — one source of truth (REQ-19).
    ("appearance", "Interface font", "interfaceFontFamily"),
    ("appearance", "Text font", "textFontFamily"),
    ("appearance", "Monospace font", "monospaceFontFamily"),
    ("appearance", "Font size", "baseFontSize"),
    // issue #416: Appearance > "Accent color" is live on the vault's appearance.json
    // "accentColor" ("#rrggbb", "" = theme default; themefs::fonts / set_font kind "accent",
    // docs/accent R1-R10). Its control is ui/main.js accCtl: [Restore default][input type=color].
    ("appearance", "Accent color", "accentColor"),
    // issue #220: General > Language is live on ~/.opensidian.json "language" ("auto" or a
    // locales/ code; main.rs lang_setting / i18n_set, CONFIG_KEYS above). Its control is
    // ui/main.js langCtl: Auto (system) + the six native names, switched live (ui/i18n.js).
    ("general", "Language", "language"),
    // goal update-check: stock's General > "Automatic updates" row, relabelled AUTO_UPDATES_LABEL,
    // is the live toggle of ~/.opensidian.json "updateAuto" (updates::AUTO_KEY, absent = on;
    // update_auto_get / update_auto_set, CONFIG_KEYS above). Its control is ui/main.js updAutoCtl.
    // Desktop only: the web overlay drops the row (Overlay::auto_updates, the check is native-only).
    ("general", "Automatic updates", "updateAuto"),
    // issue #439: the Opensidian-only Appearance > Advanced "Window corners" overlay row (Round /
    // Edgy, Linux only — see Overlay::window_corners), the vault's appearance.json "opensidianWindowCorners"
    // (themefs::window_corners / set_window_corners, absent = round); VAULT_KEYS below.
    ("appearance", WC_LABEL, "opensidianWindowCorners"),
    // issue #538: the Opensidian-only Appearance > Font "Cursor style" overlay row (7 DECSCUSR
    // styles, all platforms — see CS_LABEL below), the vault's appearance.json
    // "opensidianCaretStyle" (themefs::caret_style / set_caret_style, absent = 0 Default).
    ("appearance", CS_LABEL, "opensidianCaretStyle"),
];

/// Keys that back a settings row and live in the VAULT's .obsidian/app.json,
/// read and merge-written by main.rs (app_bool_in / set_app_bool_in).
/// `app_keys_are_all_touched_by_main` pins this list to the source.
pub const APP_KEYS: &[&str] = &["strictLineBreaks", "propertiesInDocument", "foldHeading"];

/// Keys that back a settings row but live in the VAULT's .obsidian/appearance.json
/// (Obsidian's file, byte-wise round-trip — src-tauri/src/themefs.rs), not in
/// ~/.opensidian.json. Same invariant as CONFIG_KEYS, different home:
/// `vault_keys_are_all_touched_by_themefs` pins this list to the source.
pub const VAULT_KEYS: &[&str] = &[
    "enabledCssSnippets",
    "cssTheme",
    "baseFontSizeAction",
    "baseFontSize",
    "interfaceFontFamily",
    "textFontFamily",
    "monospaceFontFamily",
    "opensidianWindowCorners",
    "accentColor",
    "opensidianCaretStyle",
];

/// nav entry -> tab id used in structure.tsv's first column
const OPTIONS_TABS: &[(&str, &str)] = &[
    ("General", "general"),
    ("Appearance", "appearance"),
    ("Interface", "interface"),
    ("Editor", "editor"),
    ("Files and links", "fileslinks"),
    ("Hotkeys", "hotkeys"),
    ("Keychain", "keychain"),
];

/* goal/noplugins (operator 2026-10-01: "remove the core and community plugin
   items in the settings menu. all of them also the sub section."). A
   DELIBERATE deviation from Obsidian 1.13.7. The recon transcript stays the
   untouched Obsidian oracle (nav.tsv still lists them, structure.tsv still holds
   their rows); the model simply does not carry them. Nothing is lost: every
   row on these panes was keyless (none is in BACKED) and the per-plugin panes
   had no rows at all — docs/noplugins/inventory.md has the census and the
   grep evidence. */
/// nav names dropped from the model: matches the two Options ENTRIES and the
/// "Core plugins" GROUP (heading + every entry under it)
pub const REMOVED_NAV: &[&str] = &["Core plugins", "Community plugins"];
/// structure.tsv tabs whose rows are dropped with their nav entries
pub const REMOVED_TABS: &[&str] = &["coreplugins", "community"];

/* goal/settings-general (operator 2026-10-19): General shows OPENSIDIAN, not the
   reference app. Another DELIBERATE deviation applied as an overlay, like the
   plugin panes above: structure.tsv stays the untouched recon oracle, the
   model rewrites, adds or drops the rows named here and nothing else.
     - the top row is Opensidian's own version (CARGO_PKG_VERSION), with no
       stock installer version in its description
     - a "Plugin API version" row right under it, read from the ONE source
       (plugin_store::COMPAT_APP_VERSION via compat_app_version!)
     - Automatic updates (goal update-check): relabelled "Check for updates
       automatically", a live toggle (default on) of the one automatic check
       (updates.rs update_auto: after start, at most once per 24 h, the same
       signed-release check as the button; nothing downloaded or installed).
       Desktop only: the web overlay drops the row (Overlay::auto_updates).
     - Receive early access versions and Account > Commercial license: gone
     - Help: opens https://www.opensidian.org (an ACTION row, see ACTIONS)
   The description deliberately does not name the reference app: the nob probe
   (ui/main.js nobTok) walks every model string and refuses that word. */
/// the desktop's version-row description (its label and the plugin API label are built by the
/// front end: the version and the plugin API literal live with it, see `Overlay`)
pub const VERSION_DESC: &str = "The Opensidian release you are running. Check for updates looks for a newer signed release on GitHub.";
/// the web build's version-row description: no signed-release check, the service worker offers a new build
pub const VERSION_DESC_WEB: &str = "The Opensidian release this web app runs. A new version is offered when the page reloads.";
/// ACTIONS names the version row by this marker: its label is the front end's `Overlay::version_label`
pub const VERSION_ROW: &str = "(version row)";
const API_DESC: &str = "Plugin API this build implements; plugins requiring a newer minAppVersion are refused.";
/// goal update-check: stock's "Automatic updates" row, relabelled (the app only checks, it never updates itself)
pub const AUTO_UPDATES_LABEL: &str = "Check for updates automatically";
const AUTO_UPDATES_DESC: &str = "After start, at most once a day, ask GitHub (api.github.com) anonymously for a newer signed release and show a notice. No identifier, no telemetry; nothing is downloaded or installed. Off: no automatic request at all.";
const HELP_DESC: &str = "Learn how to use Opensidian and get help at www.opensidian.org.";
/// the Help row's target, opened through open_external (xdg-open)
pub const HELP_URL: &str = "https://www.opensidian.org";
/* issue #439 (operator 2026-12-04: "make this an option round or edgy in appearance menu, make
   round the default"). An Opensidian-only OVERLAY row like the Plugin API row: stock has no such
   setting, structure.tsv stays the untouched oracle. Appearance > Advanced, right under "Custom
   app icon" (the window-level card). Live dropdown (ui/main.js wcCtl: the app's .ctxmenu, Round /
   Edgy) on appearance.json "opensidianWindowCorners" (BACKED above). LINUX ONLY: macOS (AppKit)
   and Windows 11 (DWM) round the window natively and the frameless Linux window is the only one
   with square corners, so elsewhere the row would be a no-op and is not in the model at all. */
pub const WC_LABEL: &str = "Window corners";
const WC_DESC: &str = "Round the corners of the Opensidian window like other desktop apps. Corners are always square while the window is maximized, fullscreen or tiled.";
/* app-i18n: the recon transcript marks a description Obsidian draws in its warning colour with a
   trailing transcriber note. The note is NOT text the app shows (it was painted literally until
   app-i18n, and translators carried it into the .ftl): the model drops it and sets Row.warn, and
   ui/main.js paints that description in --text-warning. structure.tsv stays the untouched oracle. */
/// the transcriber note on a warning-coloured description (structure.tsv column 4)
pub const DESC_WARN_NOTE: &str = " (description rendered in WARNING ORANGE)";
/* issue #538 (operator 2026-12-14: "in appearance settings create a new pull down that allows
   changing the cursor from the existing caret. we want all of them"). An Opensidian-only OVERLAY
   row (structure.tsv stays the untouched oracle), Appearance > Font right under "Quick font size
   adjustment", ALL platforms (web too). Live dropdown (ui/main.js csCtl: the app's .ctxmenu, the 7
   DECSCUSR styles) on appearance.json "opensidianCaretStyle" (BACKED above, themefs::caret_style). */
pub const CS_LABEL: &str = "Cursor style";
const CS_DESC: &str = "Shape of the text cursor in the editor: block, underline or bar, blinking or steady. Default keeps the standard cursor.";
/// (tab, label) rows the model drops from a kept pane
pub const REMOVED_ROWS: &[(&str, &str)] = &[
    ("general", "Receive early access versions"),
    ("general", "Commercial license"),
];
/// (tab, label) -> action: a row whose control runs an app ACTION rather than
/// writing a config key. Enabled like a backed row; ui/main.js SACT must carry a
/// handler for every action named here (`actions_are_all_handled_by_the_ui`).
pub const ACTIONS: &[(&str, &str, &str)] = &[("general", "Help", "help"), ("general", VERSION_ROW, "check_updates")];

/// the per-front-end part of the model: what the transcript's General / Appearance / Keychain rows
/// become on this platform. Desktop: src-tauri settings.rs OVERLAY; web: crates/web backend.rs.
#[derive(Debug, Clone, Copy)]
pub struct Overlay {
    /// the General pane's top row ("Version x.y.z" of the running build)
    pub version_label: &'static str,
    pub version_desc: &'static str,
    /// the "Plugin API version" row under it; None = no row (no community plugins on this platform)
    pub api_label: Option<&'static str>,
    /// issue #439: the Window corners overlay row (frameless Linux window only)
    pub window_corners: bool,
    /// the Keychain pane (secrets_op over the OS keychain; none on the web)
    pub keychain: bool,
    /// goal update-check (#532/#545): General > "Check for updates automatically" (the automatic
    /// signed-release check after start). Native only: on the web no update check exists, the row is
    /// not in the model at all.
    pub auto_updates: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Control {
    Toggle,
    Dropdown,
    Slider,
    Text,
    Button,
    Buttons,
    Nav,
    Color,
    List,
    None,
}

impl Control {
    pub fn parse(s: &str) -> Option<Control> {
        Some(match s {
            "toggle" => Control::Toggle,
            "dropdown" => Control::Dropdown,
            "slider" => Control::Slider,
            "text" => Control::Text,
            "button" => Control::Button,
            "buttons" => Control::Buttons,
            "nav" => Control::Nav,
            "color" => Control::Color,
            "list" => Control::List,
            "none" => Control::None,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Row {
    /// tab id (structure.tsv column 1), e.g. "fileslinks"
    pub tab: &'static str,
    /// section heading inside the tab, or None for the tab's first (unheaded) card
    pub section: Option<&'static str>,
    pub label: &'static str,
    pub desc: &'static str,
    pub control: Control,
    /// what Obsidian showed as the value — rendered as dead text on disabled rows
    pub default_shown: &'static str,
    /// the recon screenshot this row was transcribed from
    pub shot: &'static str,
    /// the config key backing this row, or None
    pub key: Option<&'static str>,
    /// the app action this row's control runs (ACTIONS), or None
    pub action: Option<&'static str>,
    /// enabled == key.is_some() || action.is_some(); carried explicitly so the frontend never
    /// re-derives the rule, and asserted in `enabled_iff_backed_by_a_real_key`
    pub enabled: bool,
    /// the description is drawn in the warning colour (ui/main.js: .sdesc.mod-warning)
    pub warn: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct NavEntry {
    pub group: &'static str,
    pub order: u32,
    pub entry: &'static str,
    /// pane id: the structure.tsv tab for Options entries, "cp-<slug>" for the
    /// per-core-plugin entries (nav entry + empty pane is in scope, the pane
    /// contents are not — see the brief, section 2 OUT)
    pub id: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Counts {
    /// nav entries = panes
    pub tabs: usize,
    pub rows: usize,
    pub enabled: usize,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Model {
    pub nav: Vec<NavEntry>,
    pub rows: Vec<Row>,
    pub counts: Counts,
}

fn key_for(tab: &str, label: &str) -> Option<&'static str> {
    BACKED
        .iter()
        .find(|(t, l, _)| *t == tab && *l == label)
        .map(|(_, _, k)| *k)
}

pub fn parse_rows(o: &Overlay) -> Vec<Row> {
    let mut out = Vec::new();
    for line in STRUCTURE_TSV.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 7 {
            continue; // shape is pinned by `transcript_shape_is_exactly_seven_columns`
        }
        if REMOVED_TABS.contains(&f[0]) || (!o.keychain && f[0] == "keychain") {
            continue; // goal/noplugins: no nav entry opens these panes any more
        }
        let control = match Control::parse(f[4]) {
            Some(c) => c,
            None => continue, // pinned by `every_control_word_is_known`
        };
        if REMOVED_ROWS.iter().any(|(t, l)| *t == f[0] && *l == f[2]) {
            continue; // goal/settings-general: early access + Commercial license
        }
        let key = key_for(f[0], f[2]);
        let action = action_for(f[0], f[2]);
        let mut row = Row {
            tab: f[0],
            section: if f[1] == "-" { None } else { Some(f[1]) },
            label: f[2],
            desc: f[3].strip_suffix(DESC_WARN_NOTE).unwrap_or(f[3]),
            control,
            default_shown: f[5],
            shot: f[6],
            key,
            action,
            enabled: key.is_some() || action.is_some(),
            warn: f[3].ends_with(DESC_WARN_NOTE),
        };
        let version_row = f[0] == "general" && f[1] == "-" && f[2].starts_with("Version ");
        if version_row {
            row.label = o.version_label;
            row.desc = o.version_desc;
            // Check for updates: an ACTION row (updates.rs update_check), keyed by the NEW label
            row.action = action_for("general", VERSION_ROW);
            row.enabled = row.key.is_some() || row.action.is_some();
        } else if f[0] == "general" && f[2] == "Automatic updates" {
            if !o.auto_updates {
                continue; // web: no update check exists, so no row for it (goal wasm-merge3)
            }
            row.label = AUTO_UPDATES_LABEL;
            row.desc = AUTO_UPDATES_DESC;
            row.default_shown = "on"; // updates::auto_on: absent = on (operator); the live control draws the stored value
        } else if f[0] == "general" && f[2] == "Help" {
            row.desc = HELP_DESC;
        }
        let icon_row = f[0] == "appearance" && f[2] == "Custom app icon";
        let quickfont_row = f[0] == "appearance" && f[2] == "Quick font size adjustment";
        out.push(row);
        if quickfont_row {
            let key = key_for("appearance", CS_LABEL);
            out.push(Row {
                tab: "appearance",
                section: Some(f[1]),
                label: CS_LABEL,
                desc: CS_DESC,
                control: Control::Dropdown,
                default_shown: "Default",
                shot: f[6],
                key,
                action: None,
                enabled: key.is_some(),
                warn: false,
            });
        }
        if icon_row && o.window_corners {
            let key = key_for("appearance", WC_LABEL);
            out.push(Row {
                tab: "appearance",
                section: Some(f[1]),
                label: WC_LABEL,
                desc: WC_DESC,
                control: Control::Dropdown,
                default_shown: "Round",
                shot: f[6],
                key,
                action: None,
                enabled: key.is_some(),
                warn: false,
            });
        }
        if let Some(api_label) = o.api_label.filter(|_| version_row) {
            out.push(Row {
                tab: "general",
                section: None,
                label: api_label,
                desc: API_DESC,
                control: Control::None,
                default_shown: "-",
                shot: f[6],
                key: None,
                action: None,
                enabled: false,
                warn: false,
            });
        }
    }
    out
}

fn action_for(tab: &str, label: &str) -> Option<&'static str> {
    ACTIONS
        .iter()
        .find(|(t, l, _)| *t == tab && *l == label)
        .map(|(_, _, a)| *a)
}

fn slug(entry: &str) -> String {
    entry
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

pub fn parse_nav(o: &Overlay) -> Vec<NavEntry> {
    let mut out = Vec::new();
    for line in NAV_TSV.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 3 {
            continue;
        }
        if REMOVED_NAV.contains(&f[0]) || REMOVED_NAV.contains(&f[2]) || (!o.keychain && f[2] == "Keychain") {
            continue; // goal/noplugins: the group heading, its entries, and the two Options entries
        }
        let Ok(order) = f[1].parse::<u32>() else { continue };
        let id = match OPTIONS_TABS.iter().find(|(e, _)| *e == f[2]) {
            Some((_, tab)) if f[0] == "Options" => (*tab).to_string(),
            _ => format!("cp-{}", slug(f[2])),
        };
        out.push(NavEntry { group: f[0], order, entry: f[2], id });
    }
    out
}

/// the frontend's whole table from the parsed rows and nav (each front end memoises its own)
pub fn model_of(nav: &[NavEntry], rows: &[Row]) -> Model {
    let nav: Vec<NavEntry> = nav.to_vec();
    let rows: Vec<Row> = rows.to_vec();
    let counts = Counts {
        tabs: nav.len(),
        rows: rows.len(),
        enabled: rows.iter().filter(|r| r.enabled).count(),
    };
    Model { nav, rows, counts }
}

/* goal cvf-board (CVR-A-013/014/015/016/079/092/093, CVR-C-103): the Canvas core plugin's two VAULT
   config files, in stock's format — <vault>/.obsidian/canvas.json (the Canvas settings page and the
   board's snap toggles) and <vault>/.obsidian/core-plugins.json (the Canvas on/off switch). They work in
   a restricted vault: this is app code, not a plugin, so nothing here goes through plugin_vfs.
   Reached through the `settings_model` command's optional `vcfg` argument (the one settings command the
   app already registers): absent = the settings model as before; present = read (no patch) or merge a
   patch into one of the two files and return the file's whole object afterwards.
   Same rules as graph.json in main.rs: a MERGE into the parsed object (keys we do not own round-trip),
   an unparsable or non-object file is REFUSED rather than replaced, only our keys with their types are
   accepted, and the write goes through the vault dir fd (no-follow `.obsidian`, random temp, renameat),
   2-space pretty JSON like stock. */
pub const CANVAS_REL: &str = ".obsidian/canvas.json";
pub const CORE_REL: &str = ".obsidian/core-plugins.json";
/// issue #115: the Daily notes core plugin's options — stock's file and keys (format / folder / template /
/// autorun), read and merged like the two above (ui/main.js DN block, ui/plugins/settings.js pane)
pub const DAILY_REL: &str = ".obsidian/daily-notes.json";
/// goal tpl-ui: the Templates core plugin's options, stock's file and keys (folder, dateFormat, timeFormat)
pub const TEMPLATES_REL: &str = ".obsidian/templates.json";
/// goal tpl-parity: the Templater core plugin's options — the community Templater 2.26.0 data.json keys (so its
/// data.json imports 1:1), minus the keys of the unsupported custom-JS features (user scripts, system commands,
/// startup templates). The trigger itself is NOT here: it is device-only (app store), as stock keeps it in localStorage.
pub const TEMPLATER_REL: &str = ".obsidian/templater.json";
/// the most rows a Templater list setting holds (folder / regex templates, hotkeys, excluded folders)
pub const TEMPLATER_ROWS: usize = 200;
/// the longest file regex we store (the matcher compiles it with size limits too: tplcmd::bounded_regex)
pub const TEMPLATER_REGEX_MAX: usize = 1024;
/// File recovery core plugin (stock 1.13.7 RECON A2): {"intervalMinutes":N,"keepDays":N}, read by filehist.rs
pub const FILE_RECOVERY_REL: &str = ".obsidian/file-recovery.json";
/// goal excal-settings: the Excalidraw core plugin's options (Settings > Core plugins > Excalidraw), keyed like the
/// community plugin's own options, each with its type (vcfg_key_ok). NEVER a network key: "Allow network access"
/// is the app-side grant (excalnet.rs), because a vault file is attacker-shippable
pub const EXCAL_REL: &str = ".obsidian/excalidraw.json";
/// FR-ENTRY-10: the vault's hotkeys.json ({"<command id>":[{"modifiers":[..],"key":".."}]}), READ-ONLY here:
/// vcfg_key_ok accepts no key of it, so a patch is always refused (ours keeps edited chords in ~/.opensidian.json)
pub const HOTKEYS_REL: &str = ".obsidian/hotkeys.json";

/// one vault-config request from the frontend (ui/plugins/settings.js)
#[derive(Debug, serde::Deserialize)]
pub struct VaultCfg {
    /// "canvas" | "core-plugins" | "daily-notes" | "excalidraw" | "file-recovery"
    pub file: String,
    /// None = read; Some(object) = merge these keys
    #[serde(default)]
    pub patch: Option<serde_json::Value>,
}

pub fn vcfg_rel(file: &str) -> Result<&'static str, String> {
    match file {
        "canvas" => Ok(CANVAS_REL),
        "core-plugins" => Ok(CORE_REL),
        "daily-notes" => Ok(DAILY_REL),
        "templates" => Ok(TEMPLATES_REL),
        "templater" => Ok(TEMPLATER_REL),
        "file-recovery" => Ok(FILE_RECOVERY_REL),
        "excalidraw" => Ok(EXCAL_REL),
        "hotkeys" => Ok(HOTKEYS_REL),
        f => Err(format!("vault config {f:?} is not one of ours")),
    }
}

/// the keys each file accepts from us, each with its type
pub fn vcfg_key_ok(file: &str, k: &str, v: &serde_json::Value) -> Result<(), String> {
    let one_of = |set: &[&str]| v.as_str().is_some_and(|s| set.contains(&s));
    let ok = match (file, k) {
        ("canvas", "newFileLocation") => one_of(&["same", "current", "root", "folder"]),
        ("canvas", "newFileFolderPath") => v.as_str().is_some_and(|s| s.len() <= 1024 && !s.contains('\0') && !s.split('/').any(|c| c == "..")),
        ("canvas", "defaultWheelBehavior") => one_of(&["pan", "zoom"]),
        ("canvas", "defaultModDragBehavior") => one_of(&["menu", "text", "note", "media", "web", "group"]),
        ("canvas", "showCardNames") => one_of(&["always", "hover", "never"]),
        ("canvas", "zoomThreshold") => v.as_f64().is_some_and(|x| x.is_finite() && (0.0..=400.0).contains(&x)),
        ("canvas", "snapToGrid") | ("canvas", "snapToObjects") => v.is_boolean(),
        // #116: the Audio recorder on/off switch sits next to Canvas's, same shape
        ("core-plugins", "canvas") | ("core-plugins", "audio-recorder") | ("core-plugins", "daily-notes") | ("core-plugins", "file-recovery") => v.is_boolean(),
        // goal excal-core: the Excalidraw core plugin switch (off unless true). Its "Allow network access" is NOT a
        // vault key here: a vault file is attacker-shippable, so the network grant needs the app-side consent too
        ("core-plugins", "excalidraw") => v.is_boolean(),
        // goal bases-p2: the Bases core plugin switch, OUR key "os-bases" (off unless true; feature flag until P5): a
        // stock vault carries "bases": true by default, which must not turn the unfinished UI on. Its remote-content
        // grant is NOT a vault key (D-1, app-side basesnet.rs)
        ("core-plugins", "os-bases") => v.is_boolean(),
        // File recovery (RECON A2; gates FR-ENTRY-13, FR-STORE-08): numbers as the settings field parses them, never
        // strings: "1e2" = 100, a fraction ("0.25") as typed, and keepDays 0 = the BLANK History length stock writes
        // (read back as the 7 d default, filehist::Settings::from_json); negative / non-finite / over the cap = refused
        ("file-recovery", "intervalMinutes") => v.as_f64().is_some_and(|n| n.is_finite() && (0.0..=crate::filerec::MAX_INTERVAL_MINUTES as f64).contains(&n)),
        ("file-recovery", "keepDays") => v.as_f64().is_some_and(|n| n.is_finite() && (0.0..=crate::filerec::MAX_KEEP_DAYS as f64).contains(&n)),
        // issue #115: daily-notes.json. folder / template are vault-relative paths: no "..", no NUL, not absolute,
        // no hidden component (the note writer refuses those as well: main.rs safe_rel). The format is a moment
        // pattern; it may hold "/" (nested folders) and the note name it yields is checked again on create.
        ("daily-notes", "folder") | ("daily-notes", "template") => v.as_str().is_some_and(daily_rel_ok),
        ("daily-notes", "format") => v.as_str().is_some_and(|s| s.len() <= 256 && !s.contains('\0')),
        ("daily-notes", "autorun") => v.is_boolean(),
        // goal tpl-ui: templates.json (stock keys). The folder is a vault-relative path like daily-notes' (no "..",
        // hidden component, "\\", NUL); the formats are moment patterns. NOTHING that turns on automatic rendering
        // lives in a vault file: the triggers are app-side (ls_set "<vault id>-templates"), so a synced vault cannot
        // enable them.
        ("templates", "folder") => v.as_str().is_some_and(daily_rel_ok),
        ("templates", "dateFormat") | ("templates", "timeFormat") => v.as_str().is_some_and(|s| s.len() <= 256 && !s.contains('\0')),
        ("core-plugins", "templates") => v.is_boolean(),
        // goal tpl-parity: templater.json = Templater 2.26.0 data.json keys. Paths are vault-relative (daily_rel_ok);
        // lists are capped at TEMPLATER_ROWS; a file regex is only stored text here (<= TEMPLATER_REGEX_MAX bytes) and
        // compiled with size limits when a new note is matched. None of these keys can turn rendering on: the trigger
        // is device-only (app store), and the unsupported custom-JS keys (user_scripts_folder, templates_pairs,
        // startup_templates, shell_path, command_timeout, intellisense_render) are not ours to write.
        ("templater", "templates_folder") => v.as_str().is_some_and(daily_rel_ok),
        ("templater", "trigger_on_file_creation_mode") => one_of(&["none", "folder", "regex"]),
        ("templater", "auto_jump_to_cursor") | ("templater", "jump_to_cursor_after_file_name")
        | ("templater", "syntax_highlighting") | ("templater", "syntax_highlighting_mobile") => v.is_boolean(),
        ("templater", "data_version") => v.as_u64() == Some(2),
        ("templater", "enabled_templates_hotkeys") | ("templater", "ignore_folders_on_creation") => v
            .as_array()
            .is_some_and(|a| a.len() <= TEMPLATER_ROWS && a.iter().all(|x| x.as_str().is_some_and(daily_rel_ok))),
        ("templater", "folder_templates") => v.as_array().is_some_and(|a| {
            a.len() <= TEMPLATER_ROWS
                && a.iter().all(|r| {
                    r.as_object().is_some_and(|o| o.len() == 2)
                        && r.get("folder").and_then(|x| x.as_str()).is_some_and(daily_rel_ok)
                        && r.get("template").and_then(|x| x.as_str()).is_some_and(daily_rel_ok)
                })
        }),
        ("templater", "file_templates") => v.as_array().is_some_and(|a| {
            a.len() <= TEMPLATER_ROWS
                && a.iter().all(|r| {
                    r.as_object().is_some_and(|o| o.len() == 2)
                        && r.get("regex").and_then(|x| x.as_str()).is_some_and(|s| s.len() <= TEMPLATER_REGEX_MAX && !s.contains('\0'))
                        && r.get("template").and_then(|x| x.as_str()).is_some_and(daily_rel_ok)
                })
        }),
        // goal excal-settings: the options of the community Excalidraw plugin that apply to the core plugin (same
        // names). Folder / template: vault-relative paths, as daily-notes (no "..", hidden component, "\\", NUL);
        // the new file itself is still created through excal_io (vault-confined, O_EXCL). Name parts: one path
        // component's worth of text, no separator. No key here can name a URL or turn on network access.
        ("excalidraw", "folder") | ("excalidraw", "templateFilePath") => v.as_str().is_some_and(daily_rel_ok),
        ("excalidraw", "drawingFilenamePrefix") | ("excalidraw", "drawingFilenameDateTime") => v.as_str().is_some_and(excal_name_part_ok),
        ("excalidraw", "showSplashscreen") | ("excalidraw", "disableContextMenu") | ("excalidraw", "matchTheme")
        | ("excalidraw", "matchThemeAlways") | ("excalidraw", "matchThemeTrigger") | ("excalidraw", "zoomToFitOnOpen")
        | ("excalidraw", "zoomToFitOnResize") | ("excalidraw", "exportEmbedScene") | ("excalidraw", "exportWithBackground")
        | ("excalidraw", "exportWithTheme") => v.is_boolean(),
        ("excalidraw", "defaultMode") => one_of(&["normal", "zen", "view", "view-mobile"]),
        ("excalidraw", "defaultPenMode") => one_of(&["never", "mobile", "always"]),
        ("excalidraw", "zoomToFitMaxLevel") => v.as_f64().is_some_and(|x| x.is_finite() && (0.5..=10.0).contains(&x)),
        ("excalidraw", "pngExportScale") => v.as_f64().is_some_and(|x| x.is_finite() && (1.0..=5.0).contains(&x)),
        _ => return Err(format!("{file}.json: key {k:?} is not ours to write")),
    };
    if ok { Ok(()) } else { Err(format!("{file}.json: bad value for {k:?}")) }
}

/// issue #115: a daily-notes.json folder / template value we may write: "" (unset) or a vault-relative path
/// ("Daily", "/Daily/" — stock strips the slashes —, "Templates/Daily.md"); never "..", NUL, "\\" or a hidden
/// component, so no value we store can name a place outside the vault
pub fn daily_rel_ok(s: &str) -> bool {
    s.len() <= 1024
        && !s.contains('\0')
        && !s.contains('\\')
        && s.split('/').map(str::trim).filter(|c| !c.is_empty()).all(|c| c != ".." && !c.starts_with('.'))
}

/// goal excal-settings: a filename prefix / date pattern of a new drawing: short, one name component's worth (no
/// "/" or "\\"), no control character. The name it yields is created through excal_io, which checks it again
pub fn excal_name_part_ok(s: &str) -> bool {
    s.chars().count() <= 128 && !s.contains(['/', '\\']) && !s.chars().any(char::is_control)
}

/// goal fhmig (FR-MIG-05/06, stock 1.13.7 black box): an older Obsidian left core-plugins.json as an ARRAY of the
/// enabled ids. Stock reads it as: a listed id = on, a legacy id not listed = off (so no "file-recovery" = File
/// recovery OFF, [] = every legacy plugin off), plugins newer than the array format (canvas, properties, bookmarks,
/// bases) keep their default. Read the same object here; a switch then writes it back as an object, as stock does.
const CORE_LEGACY_IDS: &[&str] = &[
    "file-explorer", "global-search", "switcher", "graph", "backlink", "outgoing-link", "tag-pane", "page-preview",
    "daily-notes", "templates", "note-composer", "command-palette", "slash-command", "editor-status",
    "markdown-importer", "zk-prefixer", "random-note", "outline", "word-count", "slides", "audio-recorder",
    "workspaces", "file-recovery", "publish", "sync", "footnotes", "webviewer",
];
pub fn core_from_array(a: &[serde_json::Value]) -> serde_json::Value {
    let mut o: serde_json::Map<String, serde_json::Value> = CORE_LEGACY_IDS.iter().map(|k| (k.to_string(), false.into())).collect();
    for id in a.iter().filter_map(serde_json::Value::as_str) {
        o.insert(id.to_string(), true.into());
    }
    serde_json::Value::Object(o)
}

/// a vault config file's body as an object: absent / empty = {}; a legacy core-plugins.json array of ids =
/// core_from_array; unparsable / any other non-object = Err (the write refuses it, never replaces it)
pub fn vcfg_parse(rel: &str, body: &str) -> Result<serde_json::Value, String> {
    if body.trim().is_empty() {
        return Ok(serde_json::json!({}));
    }
    let v: serde_json::Value = serde_json::from_str(body).map_err(|e| format!("{rel} is not JSON ({e}) — refusing to overwrite it"))?;
    if let Some(a) = v.as_array().filter(|a| rel == CORE_REL && a.iter().all(serde_json::Value::is_string)) {
        return Ok(core_from_array(a));
    }
    if v.is_object() { Ok(v) } else { Err(format!("{rel} is not a JSON object — refusing to overwrite it")) }
}

/// a write request's patch, every key checked against `vcfg_key_ok` BEFORE the file is read
pub fn vcfg_patch<'a>(req: &'a VaultCfg) -> Result<Option<&'a serde_json::Map<String, serde_json::Value>>, String> {
    let Some(patch) = &req.patch else { return Ok(None) };
    let p = patch.as_object().ok_or("vault config patch is not an object")?;
    for (k, val) in p {
        vcfg_key_ok(&req.file, k, val)?;
    }
    Ok(Some(p))
}

/// MERGE a checked patch into the file's current object (vcfg_parse): (the whole object afterwards, its 2-space
/// pretty JSON like stock)
pub fn vcfg_merge(mut v: serde_json::Value, patch: &serde_json::Map<String, serde_json::Value>) -> Result<(serde_json::Value, String), String> {
    let o = v.as_object_mut().ok_or("not an object")?;
    for (k, val) in patch {
        o.insert(k.clone(), val.clone());
    }
    let out = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    Ok((v, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESK: Overlay = Overlay { version_label: "Version 9.9.9", version_desc: VERSION_DESC, api_label: Some("Plugin API version 1.0.0"), window_corners: true, keychain: true, auto_updates: true };
    const WEB: Overlay = Overlay { version_label: "Version 9.9.9", version_desc: VERSION_DESC_WEB, api_label: None, window_corners: false, keychain: false, auto_updates: false };

    /// the web overlay drops exactly the Keychain pane (nav + rows), the plugin API row, the Window corners
    /// row and the automatic update check row (native-only); everything else is the desktop table, and the
    /// version row still runs check_updates (the UI answers it)
    #[test]
    fn web_overlay_drops_keychain_api_and_window_corners_only() {
        let (dr, wr) = (parse_rows(&DESK), parse_rows(&WEB));
        let (dn, wn) = (parse_nav(&DESK), parse_nav(&WEB));
        assert!(dn.iter().any(|n| n.id == "keychain") && !wn.iter().any(|n| n.id == "keychain"));
        assert_eq!(dn.len(), wn.len() + 1);
        let kc = dr.iter().filter(|r| r.tab == "keychain").count();
        assert!(kc > 0 && !wr.iter().any(|r| r.tab == "keychain"));
        assert_eq!(dr.len(), wr.len() + kc + 3, "keychain rows + plugin API row + Window corners row + automatic update check row");
        assert!(dr.iter().any(|r| r.label == AUTO_UPDATES_LABEL && r.key == Some("updateAuto")), "desktop lost the automatic update check row");
        assert!(!wr.iter().any(|r| r.label == AUTO_UPDATES_LABEL || r.label == "Automatic updates" || r.key == Some("updateAuto")), "the web model carries an update check row");
        assert_eq!(wr.iter().filter(|r| r.label == CS_LABEL && r.enabled).count(), 1, "Cursor style is UI: live on web too");
        assert!(dr.iter().any(|r| r.label == WC_LABEL) && !wr.iter().any(|r| r.label == WC_LABEL));
        assert!(!wr.iter().any(|r| r.label.starts_with("Plugin API version")));
        let v = &wr[0];
        assert_eq!((v.tab, v.label, v.desc, v.action, v.enabled), ("general", "Version 9.9.9", VERSION_DESC_WEB, Some("check_updates"), true));
        assert_eq!(dr[1].label, "Plugin API version 1.0.0");
        for r in &wr {
            assert_eq!(r.enabled, r.key.is_some() || r.action.is_some(), "{}/{}", r.tab, r.label);
            assert!(wn.iter().any(|n| n.id == r.tab), "row {}/{} has no nav entry on web", r.tab, r.label);
        }
        let m = model_of(&wn, &wr);
        assert_eq!((m.counts.tabs, m.counts.rows), (wn.len(), wr.len()));
        assert_eq!(serde_json::to_value(&m).unwrap()["rows"][0]["control"], "button", "Control serialises lowercase");
    }

    #[test]
    fn vcfg_parse_merge_and_refuse() {
        let req = |file: &str, p: serde_json::Value| VaultCfg { file: file.into(), patch: Some(p) };
        assert_eq!(vcfg_parse(CANVAS_REL, "  ").unwrap(), serde_json::json!({}));
        assert!(vcfg_parse(CANVAS_REL, "{nope").is_err() && vcfg_parse(CANVAS_REL, "[1]").is_err());
        assert!(vcfg_parse(CANVAS_REL, "[\"a\"]").is_err(), "the legacy array form is core-plugins.json only");
        let v = vcfg_parse(CORE_REL, "[\"file-recovery\"]").unwrap();
        assert_eq!((v["file-recovery"].clone(), v["graph"].clone()), (true.into(), false.into()));
        let r = req("canvas", serde_json::json!({"snapToGrid": false}));
        let p = vcfg_patch(&r).unwrap().unwrap();
        let (v, body) = vcfg_merge(vcfg_parse(CANVAS_REL, "{\"stockOnly\": 7}").unwrap(), p).unwrap();
        assert_eq!(v, serde_json::json!({"stockOnly": 7, "snapToGrid": false}));
        assert_eq!(body, "{\n  \"stockOnly\": 7,\n  \"snapToGrid\": false\n}");
        assert!(vcfg_merge(serde_json::json!([1]), p).is_err(), "merge needs an object");
        assert!(vcfg_patch(&req("canvas", serde_json::json!({"stockOnly": 1}))).is_err());
        assert!(vcfg_patch(&req("hotkeys", serde_json::json!({"x:y": []}))).is_err());
        assert!(vcfg_patch(&req("canvas", serde_json::json!([1]))).is_err());
        assert!(vcfg_patch(&VaultCfg { file: "canvas".into(), patch: None }).unwrap().is_none());
        assert!(vcfg_rel("app").is_err());
    }
}
