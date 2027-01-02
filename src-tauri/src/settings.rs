// SPDX-License-Identifier: GPL-3.0-or-later
/*! R30 — the settings row DATA TABLE.

feedback #19 wants Obsidian's settings structure 1:1, with every control
whose behaviour does not exist rendered consistently disabled. The invariant
that keeps that from rotting is:

    a row is ENABLED if and only if it names a config key that really exists.

So the rows are DATA, not hand-written HTML. And the data is not hand-written
Rust either: it is a black-box transcript of the settings rows,
`data/settings-layout/structure.tsv`, embedded with `include_str!` and parsed
once. One source of truth for the table we render; editing the
transcript re-renders the pane, and the tests below walk it.

Backing is declared in exactly one place, `BACKED`. Everything absent from it
is keyless, and a keyless row is not in the model at all (issue #594: dozens of
switches that never moved read as a broken app; `shown`). Implementing a
setting later = one line here, and its row appears.
*/

use std::sync::OnceLock;

/// the settings row table itself (data/settings-layout/structure.tsv)
pub const STRUCTURE_TSV: &str = include_str!("../data/settings-layout/structure.tsv");
/// the settings left nav, in Obsidian's order
pub const NAV_TSV: &str = include_str!("../data/settings-layout/nav.tsv");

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
    // issue #657: Editor > Advanced "Vim key bindings", the VAULT's app.json "vimMode"
    // (main.rs vim_mode / set_vim_mode, absent = off); live on every editor via ui/main.js vimCtl.
    ("editor", "Vim key bindings", "vimMode"),
    // goal fold-heading (RECON R4): Editor > Display "Fold heading", the VAULT's app.json
    // "foldHeading" (main.rs fold_heading_in / set_fold_heading, absent = ON); APP_KEYS below.
    ("editor", "Fold heading", "foldHeading"),
    // issue #594: "Fold indent" one row below, app.json "foldIndent" (main.rs fold_indent /
    // set_fold_indent, absent = ON): list items fold their deeper-indented lines (ui/editor.js Ed.ifRange).
    ("editor", "Fold indent", "foldIndent"),
    // issue #594: rows whose behaviour the app already had without a way to set it. The first three
    // are app.json keys main.rs reads and merge-writes (absent = on / off / off); the zoom level is
    // the one Ctrl+= / Ctrl+- / Ctrl+0 keep in ~/.opensidian.json (ui/main.js zoomCtl -> cmdZoom).
    ("editor", "Readable line length", "readableLineLength"),
    ("fileslinks", "Automatically update internal links", "alwaysUpdateLinks"),
    ("fileslinks", "Show all file types", "showUnsupportedFiles"),
    ("interface", "Zoom level", "zoom"),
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
    ("general", "Automatic updates", "updateAuto"),
    // issue #439: the Opensidian-only Appearance > Advanced "Window corners" overlay row (Round /
    // Edgy, Linux only — see WC_ROW below), the vault's appearance.json "opensidianWindowCorners"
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
pub const APP_KEYS: &[&str] = &["strictLineBreaks", "propertiesInDocument", "foldHeading", "foldIndent", "vimMode", "readableLineLength", "alwaysUpdateLinks", "showUnsupportedFiles"];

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
       signed-release check as the button; nothing downloaded or installed)
     - Receive early access versions and Account > Commercial license: gone
     - Help: opens https://www.opensidian.org (an ACTION row, see ACTIONS)
   The description deliberately does not name the reference app: the nob probe
   (ui/main.js nobTok) walks every model string and refuses that word. */
/// the General pane's top row: Opensidian's version where stock shows its own
pub const VERSION_LABEL: &str = concat!("Version ", env!("CARGO_PKG_VERSION"));
const VERSION_DESC: &str = "The Opensidian release you are running. Check for updates looks for a newer signed release on GitHub.";
/// the plugin API row, inserted right under the version row
pub const API_LABEL: &str = concat!("Plugin API version ", crate::compat_app_version!());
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
/// rows the #439 overlay adds to the model on this platform (1 on Linux, 0 elsewhere)
pub const WC_ROW: usize = if cfg!(target_os = "linux") { 1 } else { 0 };
/* app-i18n: the recon transcript marks a description Obsidian draws in its warning colour with a
   trailing transcriber note. The note is NOT text the app shows (it was painted literally until
   app-i18n, and translators carried it into the .ftl): the model drops it and sets Row.warn, and
   ui/main.js paints that description in --text-warning. structure.tsv stays the untouched oracle. */
/// the transcriber note on a warning-coloured description (structure.tsv column 4)
pub const DESC_WARN_NOTE: &str = " (description rendered in WARNING ORANGE)";
/* issue #538 (operator 2026-12-14: "in appearance settings create a new pull down that allows
   changing the cursor from the existing caret. we want all of them"). An Opensidian-only OVERLAY
   row (structure.tsv stays the untouched oracle), Appearance > Font right under "Quick font size
   adjustment", ALL platforms. Live dropdown (ui/main.js csCtl: the app's .ctxmenu, the 7 DECSCUSR
   styles) on appearance.json "opensidianCaretStyle" (BACKED above, themefs::caret_style). */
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
const ACTIONS: &[(&str, &str, &str)] = &[("general", "Help", "help"), ("general", VERSION_LABEL, "check_updates")];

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
    fn parse(s: &str) -> Option<Control> {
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

/// the whole table, rows without behaviour included; `rows` is what the app shows
pub(crate) fn parse_rows() -> Vec<Row> {
    let mut out = Vec::new();
    for line in STRUCTURE_TSV.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 7 {
            continue; // shape is pinned by `transcript_shape_is_exactly_seven_columns`
        }
        if REMOVED_TABS.contains(&f[0]) {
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
            row.label = VERSION_LABEL;
            row.desc = VERSION_DESC;
            // Check for updates: an ACTION row (updates.rs update_check), keyed by the NEW label
            row.action = action_for("general", VERSION_LABEL);
            row.enabled = row.key.is_some() || row.action.is_some();
        } else if f[0] == "general" && f[2] == "Automatic updates" {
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
        if icon_row && WC_ROW == 1 {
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
        if version_row {
            out.push(Row {
                tab: "general",
                section: None,
                label: API_LABEL,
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

fn parse_nav() -> Vec<NavEntry> {
    let mut out = Vec::new();
    for line in NAV_TSV.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 3 {
            continue;
        }
        if REMOVED_NAV.contains(&f[0]) || REMOVED_NAV.contains(&f[2]) {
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

/// issue #594: a row is in the model only if it does something. Kept without a key: the "Plugin API
/// version" line (information, no control) and the Keychain rows (ui/keychain.js draws that pane live
/// and never paints them). Everything else without a key or an action is left out.
fn shown(r: &Row) -> bool {
    r.enabled || r.label == API_LABEL || r.tab == "keychain"
}

pub fn rows() -> &'static [Row] {
    static ROWS: OnceLock<Vec<Row>> = OnceLock::new();
    ROWS.get_or_init(|| parse_rows().into_iter().filter(shown).collect())
}

pub fn nav() -> &'static [NavEntry] {
    static NAV: OnceLock<Vec<NavEntry>> = OnceLock::new();
    NAV.get_or_init(parse_nav)
}

pub fn model() -> Model {
    let nav: Vec<NavEntry> = nav().to_vec();
    let rows: Vec<Row> = rows().to_vec();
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
    /// "canvas" | "comments" | "core-plugins" | "daily-notes" | "excalidraw" | "file-recovery"
    pub file: String,
    /// None = read; Some(object) = merge these keys
    #[serde(default)]
    pub patch: Option<serde_json::Value>,
}

fn vcfg_rel(file: &str) -> Result<&'static str, String> {
    match file {
        "canvas" => Ok(CANVAS_REL),
        "core-plugins" => Ok(CORE_REL),
        "daily-notes" => Ok(DAILY_REL),
        "templates" => Ok(TEMPLATES_REL),
        "templater" => Ok(TEMPLATER_REL),
        "file-recovery" => Ok(FILE_RECOVERY_REL),
        "excalidraw" => Ok(EXCAL_REL),
        "hotkeys" => Ok(HOTKEYS_REL),
        "comments" => Ok(opensidian_lib::comments::folder::CONFIG_REL),
        f => Err(format!("vault config {f:?} is not one of ours")),
    }
}

/// the keys each file accepts from us, each with its type
fn vcfg_key_ok(file: &str, k: &str, v: &serde_json::Value) -> Result<(), String> {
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
        // goal bases-p2: the Bases core plugin switch, OUR key "os-bases" (goal dfon: no key = on, false = off; the UI
        // never reads stock's own "bases" key). Its remote-content grant is NOT a vault key (D-1, app-side basesnet.rs)
        ("core-plugins", "os-bases") => v.is_boolean(),
        // #781: the Comments core plugin switch, OUR key (no key = on, false = off); Rust reads it too (commentcmd::switched_on)
        ("core-plugins", crate::commentcmd::CORE_PLUGIN) => v.is_boolean(),
        // #708 (agent-core): the Agent core plugin switch, ui/plugins/settings.js setAgentChatOn. A bool only; Rust reads
        // the same key (agentchat::cfg::CORE_PLUGIN / plugin_on: only an explicit true is on) and refuses every Agent write while off
        ("core-plugins", "agent-chat") => v.is_boolean(),
        // File recovery (RECON A2; gates FR-ENTRY-13, FR-STORE-08): numbers as the settings field parses them, never
        // strings: "1e2" = 100, a fraction ("0.25") as typed, and keepDays 0 = the BLANK History length stock writes
        // (read back as the 7 d default, filehist::Settings::from_json); negative / non-finite / over the cap = refused
        ("file-recovery", "intervalMinutes") => v.as_f64().is_some_and(|n| n.is_finite() && (0.0..=crate::filehist::MAX_INTERVAL_MINUTES as f64).contains(&n)),
        ("file-recovery", "keepDays") => v.as_f64().is_some_and(|n| n.is_finite() && (0.0..=crate::filehist::MAX_KEEP_DAYS as f64).contains(&n)),
        // #781: the comment folder, checked again at every read (Folder::load)
        ("comments", "folder") => v.as_str().is_some_and(|s| opensidian_lib::comments::folder::Folder::parse(s).is_ok()),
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
fn daily_rel_ok(s: &str) -> bool {
    s.len() <= 1024
        && !s.contains('\0')
        && !s.contains('\\')
        && s.split('/').map(str::trim).filter(|c| !c.is_empty()).all(|c| c != ".." && !c.starts_with('.'))
}

/// goal excal-settings: a filename prefix / date pattern of a new drawing: short, one name component's worth (no
/// "/" or "\\"), no control character. The name it yields is created through excal_io, which checks it again
fn excal_name_part_ok(s: &str) -> bool {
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
fn core_from_array(a: &[serde_json::Value]) -> serde_json::Value {
    let mut o: serde_json::Map<String, serde_json::Value> = CORE_LEGACY_IDS.iter().map(|k| (k.to_string(), false.into())).collect();
    for id in a.iter().filter_map(serde_json::Value::as_str) {
        o.insert(id.to_string(), true.into());
    }
    serde_json::Value::Object(o)
}

/// goal dfon (operator 2026-12-27, partly reverting defaults-off): a core plugin switch read with the SAME rule as
/// the UI's boot read (CORE_SPLIT.vaultOn / templates.js): a boolean in core-plugins.json is respected (a legacy
/// array = listed on, a legacy id not listed = off), anything else — no file, no key, a non-boolean, an unreadable
/// file (the UI's vinv(...).catch(() => ({}))) — is the plugin's default. Used where Rust acts on its own, so Rust
/// and the Core plugins switch never disagree. It is NOT a consent gate: what runs on its own keeps its own gate.
pub fn core_switch(root: &std::path::Path, key: &str, default_on: bool) -> bool {
    vcfg_load(root, CORE_REL).ok().and_then(|v| v.get(key).and_then(serde_json::Value::as_bool)).unwrap_or(default_on)
}

/// the whole file as an object; absent / empty = {}; a legacy core-plugins.json array = core_from_array;
/// unparsable / any other non-object = Err (never replaced)
fn vcfg_load(root: &std::path::Path, rel: &str) -> Result<serde_json::Value, String> {
    // #250 (audit F-3): the vaultfs fd read — no symlink at any component, no
    // FIFO / device, regular file by fstat, the 1 MiB cap on the opened fd
    let cur = match crate::vaultfs::read_string(root, std::path::Path::new(rel), 1 << 20) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) if e.kind() == std::io::ErrorKind::FileTooLarge => return Err(format!("{rel} is over 1 MiB — refusing it")),
        Err(e) => return Err(format!("{rel}: {e}")),
    };
    if cur.trim().is_empty() {
        return Ok(serde_json::json!({}));
    }
    let v: serde_json::Value = serde_json::from_str(&cur).map_err(|e| format!("{rel} is not JSON ({e}) — refusing to overwrite it"))?;
    if let Some(a) = v.as_array().filter(|a| rel == CORE_REL && a.iter().all(serde_json::Value::is_string)) {
        return Ok(core_from_array(a));
    }
    if v.is_object() { Ok(v) } else { Err(format!("{rel} is not a JSON object — refusing to overwrite it")) }
}

pub fn vcfg_in(root: &std::path::Path, req: &VaultCfg) -> Result<serde_json::Value, String> {
    let rel = vcfg_rel(&req.file)?;
    let Some(patch) = &req.patch else {
        // a read never fails the caller: an unreadable file reads as {} (defaults), the write refuses it
        return Ok(vcfg_load(root, rel).unwrap_or_else(|_| serde_json::json!({})));
    };
    let p = patch.as_object().ok_or("vault config patch is not an object")?;
    for (k, val) in p {
        vcfg_key_ok(&req.file, k, val)?;
    }
    let mut v = vcfg_load(root, rel)?;
    let o = v.as_object_mut().ok_or("not an object")?;
    for (k, val) in p {
        o.insert(k.clone(), val.clone());
    }
    let body = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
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
        let all = parse_rows();
        assert_eq!(data.len() - dropped - removed + 1 + WC_ROW + 1, all.len(), "a transcript line was silently dropped");
        assert_eq!(all.len(), 71 + WC_ROW, "row count changed — update R30 and the smoke census");
        // issue #594: 41 of them have no behaviour yet and are not in the model
        assert_eq!(all.iter().filter(|r| !shown(r)).count(), 41, "hidden-row count changed");
        assert_eq!(rows().len(), 30 + WC_ROW, "shown-row count changed — update the smoke census");
    }

    /// issue #594 ("unable to change toggles most of the time in all settings"): every row with a
    /// control that Settings draws does something, and no pane is left empty
    #[test]
    fn no_dead_control_is_shown() {
        for r in rows().iter().filter(|r| r.tab != "keychain") {
            assert!(r.enabled || r.control == Control::None, "{}/{} draws a control that does nothing", r.tab, r.label);
        }
        for n in nav() {
            assert!(rows().iter().any(|r| r.tab == n.id), "pane {} has no row left", n.id);
        }
        assert!(!rows().iter().any(|r| r.label == "Line numbers"), "a row with no behaviour is back");
        // the rows wired by #594 reach their live control, and each control its writer
        let ui = include_str!("../../ui/main.js");
        for (tab, label, key, ctl, call) in [
            ("editor", "Readable line length", "readableLineLength", "rlwCtl", "inv(\"set_readable_line_length\", { on: want })"),
            ("fileslinks", "Automatically update internal links", "alwaysUpdateLinks", "ulCtl", "inv(\"set_link_consent\", { on: want })"),
            ("fileslinks", "Show all file types", "showUnsupportedFiles", "aftCtl", "inv(\"set_all_file_types\", { on: want })"),
            ("interface", "Zoom level", "zoom", "zoomCtl", "cmdZoom(act)"),
        ] {
            let r = rows().iter().find(|r| r.tab == tab && r.label == label).unwrap_or_else(|| panic!("no {tab}/{label} row"));
            assert_eq!((r.key, r.enabled), (Some(key), true), "{tab}/{label}");
            assert!(ui.contains(&format!("if (r.key === \"{key}\") return {ctl}();")), "{key} does not reach {ctl}");
            assert!(ui.contains(call), "{ctl} does not call {call}");
        }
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
        // app.json foldHeading (default on). Recorded in
        // /workspace/goal/fold-heading/progress.md.
        // 20 -> 21 on Linux, 19 -> 20 elsewhere (issue #643): Appearance > "Base color scheme" is live
        // on ~/.opensidian.json "theme" (Adapt to system / Light / Dark). Recorded in
        // /workspace/goal/i643/progress.md.
        // 21 -> 22 on Linux, 20 -> 21 elsewhere (issue #657): Editor > Advanced "Vim key bindings" is
        // live on app.json vimMode (default off). Recorded in /workspace/goal/vim-657/progress.md.
        // 22 -> 23 on Linux, 21 -> 22 elsewhere (issue #594): Editor > "Fold indent" is live on
        // app.json foldIndent (default on). Recorded in /workspace/goal/m101-settings/progress.md.
        // 23 -> 27 on Linux, 22 -> 26 elsewhere (issue #594): Readable line length, Automatically
        // update internal links, Show all file types and Zoom level drive behaviour the app already
        // had. Recorded in /workspace/goal/m101-settings2/progress.md.
        assert_eq!(enabled, 26 + WC_ROW,"enabled-row count changed — say why in progress.md (R30)");
    }

    /// issue #657: Editor > Advanced "Vim key bindings" is live on app.json vimMode (toggle, default
    /// off) through ui/main.js vimCtl
    #[test]
    fn vim_key_bindings_row_is_live_on_app_json_vim_mode() {
        let r = rows().iter().find(|r| r.tab == "editor" && r.label == "Vim key bindings").expect("no Vim key bindings row");
        assert_eq!((r.section, r.control, r.default_shown, r.key, r.enabled), (Some("Advanced"), Control::Toggle, "off", Some("vimMode"), true));
        assert!(APP_KEYS.contains(&"vimMode"));
        let ui = include_str!("../../ui/main.js");
        assert!(ui.contains("if (r.key === \"vimMode\") return vimCtl();"), "the row's control is the live vimCtl toggle");
        assert!(ui.contains("inv(\"set_vim_mode\", { on: want })") && ui.contains("Ed.setVim(vimOn)"), "vimCtl writes app.json and switches every view live");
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
    /// (toggle, default on) through ui/main.js fhCtl; issue #594: so is "Fold indent" on foldIndent
    #[test]
    fn fold_heading_and_fold_indent_rows_are_live() {
        let r = rows().iter().find(|r| r.tab == "editor" && r.label == "Fold heading").expect("no Fold heading row");
        assert_eq!((r.section, r.control, r.default_shown, r.key, r.enabled), (Some("Display"), Control::Toggle, "on", Some("foldHeading"), true));
        assert!(APP_KEYS.contains(&"foldHeading"));
        let i = rows().iter().find(|r| r.tab == "editor" && r.label == "Fold indent").expect("no Fold indent row");
        assert_eq!((i.section, i.control, i.default_shown, i.key, i.enabled), (Some("Display"), Control::Toggle, "on", Some("foldIndent"), true));
        assert!(APP_KEYS.contains(&"foldIndent"));
        let ui = include_str!("../../ui/main.js");
        assert!(ui.contains("if (r.key === \"foldIndent\") return fiCtl();"), "the row's control is the live fiCtl toggle");
        assert!(ui.contains("inv(\"set_fold_indent\", { on: want })") && ui.contains("Ed.setFoldIndent(on)"), "fiCtl writes app.json and switches every view live");
        assert!(ui.contains("d.setAttribute(\"aria-label\", label());"), "a boolCtl switch carries its row's name (PR #779 review)");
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
        assert_eq!(a.len(), 10 + WC_ROW, "Appearance pane rows: 9 live transcript rows + Cursor style (+ Window corners on Linux)");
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
            // "Custom app icon" has no behaviour and is not shown (#594): the place is checked on the unfiltered table
            let all = parse_rows();
            let j = all.iter().position(|r| r.label == WC_LABEL).expect("no Window corners row in the table");
            assert_eq!(all[j - 1].label, "Custom app icon", "Window corners is not right under Custom app icon");
            let r = a[i];
            assert_eq!((r.section, r.control, r.default_shown, r.key, r.enabled), (Some("Advanced"), Control::Dropdown, "Round", Some("opensidianWindowCorners"), true));
            assert!(VAULT_KEYS.contains(&"opensidianWindowCorners"));
            assert!(!r.desc.replace("Opensidian", "").to_lowercase().contains("obsidian"), "the description names the reference app");
            assert_eq!(a.len(), 11, "Appearance pane rows: 9 live transcript rows + Cursor style + Window corners");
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
        let rows = parse_rows();   // the whole table: the noted row itself is not shown today (#594)
        for r in &rows {
            for note in ["WARNING ORANGE", "(description ", "rendered in"] {
                assert!(!r.desc.contains(note) && !r.label.contains(note), "row {}/{} shows a transcriber note: {:?}", r.tab, r.label, r.desc);
            }
        }
        let rb = rows.iter().find(|r| r.tab == "fileslinks" && r.label == "Rebuild vault cache").expect("Rebuild vault cache row");
        assert!(rb.warn, "Rebuild vault cache lost its warning colour");
        assert!(rb.desc.ends_with("| Learn more"), "{:?}", rb.desc);
        assert_eq!(rows.iter().filter(|r| r.warn).count(), tsv_warn, "warn must be set exactly on the noted rows");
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

    #[test]
    fn vcfg_comment_folder_stays_in_the_vault() {
        let s = |x: &str| serde_json::json!(x);
        for ok in ["comments", "meta/comments/"] {
            assert!(vcfg_key_ok("comments", "folder", &s(ok)).is_ok(), "{ok}");
        }
        for bad in ["", "..", "../x", "/etc", "C:/x", ".obsidian", ".git/x"] {
            assert!(vcfg_key_ok("comments", "folder", &s(bad)).is_err(), "{bad}");
        }
        assert!(vcfg_key_ok("comments", "folder", &serde_json::json!(7)).is_err());
        assert!(vcfg_key_ok("comments", "other", &s("x")).is_err());
    }

    /* #708: the Agent core plugin switch (setAgentChatOn: vinv("core-plugins", {"agent-chat": bool})) is persisted,
       both ways, and read back by the same rule Rust gates the Agent with; a non-bool is refused, file untouched */
    #[test]
    fn vcfg_agent_chat_switch_persists_bool_only() {
        let root = std::env::temp_dir().join(format!("opensidian-vcfg-agc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let req = |patch: serde_json::Value| VaultCfg { file: "core-plugins".into(), patch: Some(patch) };
        let disk = || -> serde_json::Value { serde_json::from_str(&std::fs::read_to_string(root.join(CORE_REL)).unwrap()).unwrap() };
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        std::fs::write(root.join(CORE_REL), "{\"canvas\": true, \"graph\": true}").unwrap();
        let v = vcfg_in(&root, &req(serde_json::json!({"agent-chat": true}))).unwrap();
        assert_eq!(v, serde_json::json!({"canvas": true, "graph": true, "agent-chat": true}));
        assert_eq!(disk(), v);
        assert!(crate::agentchat::cfg::plugin_on(&vcfg_in(&root, &VaultCfg { file: "core-plugins".into(), patch: None }).unwrap()));
        let v = vcfg_in(&root, &req(serde_json::json!({"agent-chat": false}))).unwrap();
        assert_eq!(disk()["agent-chat"], serde_json::json!(false));
        assert!(!crate::agentchat::cfg::plugin_on(&v));
        let before = std::fs::read_to_string(root.join(CORE_REL)).unwrap();
        for bad in [serde_json::json!("true"), serde_json::json!(1), serde_json::json!(null), serde_json::json!({})] {
            assert!(vcfg_in(&root, &req(serde_json::json!({"agent-chat": bad.clone()}))).is_err(), "{bad} accepted");
        }
        assert_eq!(std::fs::read_to_string(root.join(CORE_REL)).unwrap(), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    /* #708 regression class: every core plugin row the Core plugins pane can switch (CORE_DESC in
       ui/plugins/settings.js, persisted under CORE_KEY[id] or its id) and every literal key the UI writes with
       vinv("core-plugins", {...}) must be accepted by vcfg as a bool (and refused as a string), else the switch toasts
       "key ... is not ours to write" and never persists. Rows that persist elsewhere are listed with where. */
    #[test]
    fn vcfg_accepts_every_ui_core_plugin_switch() {
        const NOT_VCFG: &[(&str, &str)] = &[
            ("agent-access", "agent_set: app config ~/.opensidian.json, never a vault file"),
            ("calendar", "ls_set <vault id>-calendar: app store"),
        ];
        let st = include_str!("../../ui/plugins/settings.js");
        let block = |start: &str, end: &str| -> String {
            let i = st.find(start).unwrap_or_else(|| panic!("{start} not found in settings.js")) + start.len();
            st[i..i + st[i..].find(end).unwrap()].to_string()
        };
        let ids: Vec<String> = block("const CORE_DESC = {", "\n  };")
            .lines()
            .filter_map(|l| l.trim().split_once(':').map(|(k, _)| k.trim().trim_matches('"').to_string()))
            .filter(|k| !k.is_empty() && !k.starts_with("//"))
            .collect();
        assert!(ids.len() >= 10 && ids.iter().any(|i| i == "agent-chat"), "CORE_DESC parse: {ids:?}");
        let core_key: std::collections::HashMap<String, String> = block("const CORE_KEY = {", "}")
            .split(',')
            .filter_map(|kv| kv.split_once(':').map(|(k, v)| (k.trim().trim_matches('"').to_string(), v.trim().trim_matches('"').to_string())))
            .collect();
        assert_eq!(block("const AGENT_CHAT = \"", "\""), crate::agentchat::cfg::CORE_PLUGIN);
        for (id, _) in NOT_VCFG {
            assert!(ids.iter().any(|i| i == id), "stale NOT_VCFG entry {id}");
        }
        let mut keys: Vec<String> = ids
            .iter()
            .filter(|id| !NOT_VCFG.iter().any(|(n, _)| n == id))
            .map(|id| core_key.get(id).cloned().unwrap_or_else(|| id.clone()))
            .collect();
        // literal keys of every vinv("core-plugins", { k: ... }) write in the UI sources
        for src in [st, include_str!("../../ui/main.js"), include_str!("../../ui/filerec.js"), include_str!("../../ui/templates.js")] {
            for w in src.split("vinv(\"core-plugins\", {").skip(1) {
                let k = w.split(':').next().unwrap().trim();
                if !k.starts_with('[') {
                    keys.push(k.trim_matches('"').to_string());
                }
            }
        }
        for k in &keys {
            for b in [true, false] {
                assert!(vcfg_key_ok("core-plugins", k, &serde_json::json!(b)).is_ok(), "core plugin switch {k:?}={b} refused by vcfg");
            }
            assert!(vcfg_key_ok("core-plugins", k, &serde_json::json!("true")).is_err(), "{k:?} accepts a string");
        }
    }
}
