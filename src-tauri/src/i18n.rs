//! #220 UI translations (Project Fluent). ONE copy of every string table:
//! locales/<lang>/main.ftl at the repo root is embedded here (include_str!) and
//! handed to the webview by `i18n_load` (ui/i18n.js formats it with the vendored
//! @fluent/bundle), while Rust-side text (native dialogs) is formatted by the
//! fluent-bundle crate from the same bytes. Nothing is fetched and no file is
//! read at runtime: a language is exactly the .ftl compiled into the binary
//! (sole exception: the opt-in translator preview OPENSIDIAN_LOCALES_DIR, see
//! source()).
//!
//! English is the source language and the fallback for every missing message.
//! Placeables are NOT wrapped in Unicode isolation marks in left-to-right
//! languages (use_isolating off on both sides) so the English UI stays
//! byte-identical to the pre-i18n strings. RTL languages (RTL below) DO isolate
//! (U+2068 FSI .. U+2069 PDI around every placeable): a Latin file name or number
//! inside Arabic text would otherwise reorder with its neighbours. Native consent
//! dialogs never take Fluent output (consent.rs builds them from English
//! constants; consent_dialog_win.rs shows bidi controls as visible escapes on
//! purpose), see consent_text_never_goes_through_fluent.
// tr()/ui_lang() get their first native callers with the consent dialog extraction
#![cfg_attr(not(test), allow(dead_code))]
use fluent_bundle::{FluentArgs, FluentBundle, FluentResource, FluentValue};

/// (code, native name, ftl source) in the order the Language list shows them.
/// The native names are what each speaker calls the language; they are never
/// translated (a Japanese UI still lists "Español").
pub const LANGS: &[(&str, &str, &str)] = &[
    ("en", "English", include_str!("../../locales/en/main.ftl")),
    ("zh-CN", "中文", include_str!("../../locales/zh-CN/main.ftl")),
    ("ko", "한국어", include_str!("../../locales/ko/main.ftl")),
    ("ru", "Русский", include_str!("../../locales/ru/main.ftl")),
    ("es", "Español", include_str!("../../locales/es/main.ftl")),
    ("ja", "日本語", include_str!("../../locales/ja/main.ftl")),
    ("fr", "Français", include_str!("../../locales/fr/main.ftl")),
    ("it", "Italiano", include_str!("../../locales/it/main.ftl")),
    ("de", "Deutsch", include_str!("../../locales/de/main.ftl")),
    ("tr", "Türkçe", include_str!("../../locales/tr/main.ftl")),
    ("vi", "Tiếng Việt", include_str!("../../locales/vi/main.ftl")),
    ("th", "ไทย", include_str!("../../locales/th/main.ftl")),
    ("id", "Bahasa Indonesia", include_str!("../../locales/id/main.ftl")),
    ("hi", "हिन्दी", include_str!("../../locales/hi/main.ftl")),
    ("pt-BR", "Português (Brasil)", include_str!("../../locales/pt-BR/main.ftl")),
    ("ar", "العربية", include_str!("../../locales/ar/main.ftl")),
    ("fa", "فارسی", include_str!("../../locales/fa/main.ftl")),
    ("he", "עברית", include_str!("../../locales/he/main.ftl")),
    ("ur", "اردو", include_str!("../../locales/ur/main.ftl")),
];

/// the UI languages written right to left: their window gets <html dir="rtl">
/// (main.rs i18n_init_js before the first paint, ui/i18n.js on a live switch).
/// Every other language keeps the page as it was (no dir attribute).
pub const RTL: &[&str] = &["ar", "fa", "he", "ur"];

/// is `lang` (a LANGS code) written right to left
pub fn is_rtl(lang: &str) -> bool {
    RTL.contains(&lang)
}

/// the persisted value meaning "follow the system"; also the default
pub const AUTO: &str = "auto";

/// the .ftl source of a supported language code, None for anything else
pub fn ftl(lang: &str) -> Option<&'static str> {
    LANGS.iter().find(|l| l.0 == lang).map(|l| l.2)
}

/// is `s` a value the Language setting may hold ("auto" or a LANGS code)
pub fn valid_setting(s: &str) -> bool {
    s == AUTO || ftl(s).is_some()
}

/// TRANSLATOR PREVIEW (opt-in, off unless OPENSIDIAN_LOCALES_DIR=<dir> is set):
/// <dir>/<code>/main.ftl replaces the embedded table of that ONE language, so a
/// translator sees a draft in the running app without a rebuild, and a partial
/// draft shows English for every message it does not carry yet (the harness
/// uses exactly that to prove the fallback at runtime). English is never
/// replaced: it is the fallback and must stay the complete, compiled-in table.
/// `lang` is checked against LANGS first, so the path is always
/// <dir>/<one of our codes>/main.ftl; an unreadable, non-UTF-8 or > 1 MiB file
/// is ignored and the embedded table is used.
pub fn source(lang: &str) -> Option<std::borrow::Cow<'static, str>> {
    let dir = std::env::var_os("OPENSIDIAN_LOCALES_DIR");
    source_from(lang, dir.as_deref().map(std::path::Path::new))
}

pub fn source_from(lang: &str, dir: Option<&std::path::Path>) -> Option<std::borrow::Cow<'static, str>> {
    use std::borrow::Cow;
    let embedded = ftl(lang)?;
    if lang == "en" {
        return Some(Cow::Borrowed(embedded));
    }
    let Some(d) = dir.filter(|d| !d.as_os_str().is_empty()) else { return Some(Cow::Borrowed(embedded)) };
    let p = d.join(lang).join("main.ftl");
    let small = std::fs::metadata(&p).map(|m| m.is_file() && m.len() <= 1 << 20).unwrap_or(false);
    match small.then(|| std::fs::read_to_string(&p).ok()).flatten() {
        Some(s) => Some(Cow::Owned(s)),
        None => Some(Cow::Borrowed(embedded)),
    }
}

/// map one locale tag (POSIX "ja_JP.UTF-8", BCP 47 "zh-Hans-CN", "ru") to a
/// supported code. Every Chinese tag maps to zh-CN, the one Chinese table.
pub fn match_tag(tag: &str) -> Option<&'static str> {
    let t = tag.split(['.', '@']).next().unwrap_or("").replace('_', "-");
    let primary = t.split('-').next().unwrap_or("").to_ascii_lowercase();
    match primary.as_str() {
        "en" => Some("en"),
        "zh" => Some("zh-CN"),
        "ko" => Some("ko"),
        "ru" => Some("ru"),
        "es" => Some("es"),
        "ja" => Some("ja"),
        "fr" => Some("fr"),
        "it" => Some("it"),
        "de" => Some("de"),
        "tr" => Some("tr"),
        "vi" => Some("vi"),
        "th" => Some("th"),
        // "in" is the pre-1989 ISO 639 code for Indonesian; old Java/Android
        // locales (in_ID) still report it
        "id" | "in" => Some("id"),
        "hi" => Some("hi"),
        // only Brazilian Portuguese ships; pt-PT and bare pt get it too (closer than English)
        "pt" => Some("pt-BR"),
        "ar" => Some("ar"),
        "fa" => Some("fa"),
        // "iw" is the pre-1989 ISO 639 code for Hebrew; Java/Android still report iw_IL
        "he" | "iw" => Some("he"),
        "ur" => Some("ur"),
        _ => None,
    }
}

/// the system language from the POSIX locale variables, in their precedence
/// order LC_ALL > LC_MESSAGES > LANG (the first one set and non-empty decides,
/// like setlocale(LC_MESSAGES)); unsupported or C/POSIX -> English.
pub fn system_lang_from(get: impl Fn(&str) -> Option<String>) -> &'static str {
    for k in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Some(v) = get(k).filter(|v| !v.is_empty()) {
            return match_tag(&v).unwrap_or("en");
        }
    }
    "en"
}

pub fn system_lang() -> &'static str {
    system_lang_from(|k| std::env::var(k).ok())
}

/// the language a setting value resolves to on this system
pub fn resolve(setting: &str) -> &'static str {
    if setting == AUTO {
        return system_lang();
    }
    LANGS.iter().find(|l| l.0 == setting).map(|l| l.0).unwrap_or("en")
}

fn bundle(lang: &str) -> Option<FluentBundle<FluentResource>> {
    bundle_of(lang, source(lang)?.into_owned())
}

/// isolation marks around placeables only for right-to-left languages (module doc)
fn bundle_of(lang: &str, src: String) -> Option<FluentBundle<FluentResource>> {
    let res = FluentResource::try_new(src).ok()?;
    let id = lang.parse().ok()?;
    let mut b = FluentBundle::new(vec![id]);
    b.set_use_isolating(is_rtl(lang));
    b.add_resource(res).ok()?;
    Some(b)
}

fn format_in(lang: &str, id: &str, args: &[(&str, &str)]) -> Option<String> {
    let b = bundle(lang)?;
    let pattern = b.get_message(id)?.value()?;
    let mut fa = FluentArgs::new();
    for (k, v) in args {
        fa.set(*k, FluentValue::from(*v));
    }
    let mut errs = vec![];
    let s = b.format_pattern(pattern, Some(&fa), &mut errs);
    errs.is_empty().then(|| s.into_owned())
}

/// Rust-side text: message `id` in `lang`, else in English, else the id itself
/// (never a blank label). Native dialogs are rare, so the bundle is built per
/// call instead of held in a global.
pub fn tr(lang: &str, id: &str, args: &[(&str, &str)]) -> String {
    format_in(lang, id, args)
        .or_else(|| format_in("en", id, args))
        .unwrap_or_else(|| id.to_string())
}

/// the id fragment ui/i18n.js `slug()` derives from an English literal (the
/// settings table, command ids, menu titles): "..." -> " dots ", ASCII
/// lowercase, every run of anything but [a-z0-9] -> "-", no leading/trailing "-"
pub fn slug(s: &str) -> String {
    let s = s.replace("...", " dots ").to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// message and term ids of one .ftl source, sorted; Err on any parse error.
/// Fluent entries start in column 0 with their identifier (continuation lines
/// are indented, comments start with #), so the ids are read off those lines
/// once the whole source has parsed cleanly.
pub fn keys(src: &str) -> Result<Vec<String>, String> {
    FluentResource::try_new(src.to_string()).map_err(|(_, e)| format!("{e:?}"))?;
    let mut out: Vec<String> = src
        .lines()
        .filter_map(|l| {
            let (id, _) = l.split_once('=')?;
            let id = id.trim_end();
            let body = id.strip_prefix('-').unwrap_or(id);
            let ok = body.chars().next()?.is_ascii_alphabetic()
                && body.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            ok.then(|| id.to_string())
        })
        .collect();
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// app-i18n: transcriber / developer notes are never UI text, in any language
    /// (the English source once showed "(description rendered in WARNING ORANGE)" literally)
    #[test]
    fn no_locale_string_carries_a_developer_note() {
        const NOTES: &[&str] = &["WARNING ORANGE", "(description ", "rendered in", "TODO", "FIXME", "XXX", "(external link row)", crate::settings::DESC_WARN_NOTE];
        for (code, _, src) in LANGS {
            for (n, l) in src.lines().enumerate() {
                if l.trim_start().starts_with('#') {
                    continue; // comments are for translators
                }
                for note in NOTES {
                    assert!(!l.contains(note), "{code}/main.ftl:{} shows a developer note {note:?}: {l}", n + 1);
                }
            }
        }
    }

    #[test]
    fn every_locale_parses_and_has_the_english_key_set() {
        let en = keys(ftl("en").unwrap()).expect("en parses");
        assert!(!en.is_empty());
        let mut dup = en.clone();
        dup.dedup();
        assert_eq!(dup.len(), en.len(), "en has a duplicate id");
        for (code, _, src) in LANGS {
            let k = keys(src).unwrap_or_else(|e| panic!("{code}/main.ftl does not parse: {e}"));
            let missing: Vec<_> = en.iter().filter(|x| !k.contains(x)).collect();
            let extra: Vec<_> = k.iter().filter(|x| !en.contains(x)).collect();
            assert!(missing.is_empty() && extra.is_empty(), "{code}: missing {missing:?} extra {extra:?}");
        }
    }

    #[test]
    fn every_message_formats_without_errors_in_every_language() {
        // placeholders a translation uses must exist in English (args are
        // supplied from the English message's variables)
        for (code, _, _) in LANGS {
            let b = bundle(code).unwrap_or_else(|| panic!("{code} bundle"));
            for id in keys(ftl("en").unwrap()).unwrap() {
                if id.starts_with('-') {
                    continue;
                }
                let m = b.get_message(&id).unwrap_or_else(|| panic!("{code}: no {id}"));
                if let Some(p) = m.value() {
                    let mut fa = FluentArgs::new();
                    for v in ["v", "name", "count", "n", "path", "program", "plugin", "vault", "file", "folder", "version", "key", "url", "error", "lang", "addr", "range", "date", "files", "lines", "author", "license", "line", "construct", "class", "from", "to", "template", "list", "mode", "regex", "text"] {
                        fa.set(v, FluentValue::from("x"));
                    }
                    let mut errs = vec![];
                    let _ = b.format_pattern(p, Some(&fa), &mut errs);
                    assert!(errs.is_empty(), "{code} {id}: {errs:?}");
                }
            }
        }
    }

    /* #220 item 5: English stays byte-identical. Every surface that was extracted
       derives its id from English data (ui/main.js sRowId / cmdRow, ui/i18n.js m());
       these pin each derived en message to the literal it replaced, so an edit to
       the table, the registry or a menu call site that is not mirrored in en/main.ftl
       fails here instead of silently painting a stale string. */
    fn en(id: &str, args: &[(&str, &str)]) -> Option<String> {
        format_in("en", id, args)
    }
    /// "Version 0.9.6" -> ("Version", Some("0.9.6")), like main.js sVerArg
    fn split_version(label: &str) -> (&str, Option<&str>) {
        match label.rsplit_once(' ') {
            Some((head, v)) if v.starts_with(|c: char| c.is_ascii_digit()) && v.chars().all(|c| c.is_ascii_digit() || c == '.') => (head, Some(v)),
            _ => (label, None),
        }
    }

    #[test]
    fn slug_matches_the_webview_rule() {
        assert_eq!(slug("Open in new tab"), "open-in-new-tab");
        assert_eq!(slug("Rename..."), "rename-dots");
        assert_eq!(slug("Sort by column (A to Z)"), "sort-by-column-a-to-z");
        assert_eq!(slug("(vault root)"), "vault-root");
        assert_eq!(slug("app:open-settings"), "app-open-settings");
        assert_eq!(slug("Read-only"), "read-only");
    }

    #[test]
    fn settings_strings_are_extracted() {
        let m = crate::settings::model();
        let mut bad = vec![];
        let mut chk = |id: String, args: &[(&str, &str)], want: &str| {
            if en(&id, args).as_deref() != Some(want) {
                bad.push(format!("{id} != {want:?} (got {:?})", en(&id, args)));
            }
        };
        for n in &m.nav {
            chk(format!("snav-{}", n.id), &[], n.entry);
            chk(format!("snavh-{}", slug(n.group)), &[], n.group);
        }
        let mut painted = 0;
        for r in &m.rows {
            if r.tab == "hotkeys" || r.tab == "keychain" {
                continue; // built by code (renderHk / ui/keychain.js), not from the table
            }
            painted += 1;
            let (head, v) = split_version(r.label);
            let id = format!("set-{}-{}", r.tab, slug(head));
            let args: Vec<(&str, &str)> = v.map(|v| ("v", v)).into_iter().collect();
            chk(id.clone(), &args, r.label);
            if !matches!(r.desc, "" | "-" | "(external link row)") {
                chk(format!("{id}-desc"), &[], r.desc);
            }
            if let Some(s) = r.section {
                chk(format!("ssec-{}", slug(s)), &[], s);
            }
        }
        assert!(painted > 50, "only {painted} painted rows");
        assert!(bad.is_empty(), "{} settings strings not extracted:\n{}", bad.len(), bad.join("\n"));
    }

    #[test]
    fn reported_settings_and_default_file_names_are_localized() {
        let pairs: &[(&str, &str)] = &[
            ("core-audio-recorder-name", "Audio recorder"),
            ("core-audio-recorder-desc", "Record audio notes and save them as attachments."),
            ("core-bases-name", "Bases"),
            ("core-calendar-desc", "A month calendar of your notes in the right sidebar."),
            ("core-canvas-name", "Canvas"),
            ("core-canvas-desc", "Open and edit .canvas files (JSON Canvas): text, note, link and group cards on a board."),
            ("core-daily-notes-name", "Daily notes"),
            ("core-daily-notes-desc", "Open or create today's note from a folder, a date format and a template."),
            ("core-file-recovery-name", "File recovery"),
            ("core-file-recovery-desc", "Snapshots are only saved for Markdown files."),
            ("core-search-ph", "Search plugins..."),
            ("cp-restricted", "Restricted mode"),
            ("cp-restricted-on", "On: no community plugin code runs in this vault."),
            ("cp-restricted-off", "Off: enabled community plugins run with this app's access to your vault."),
            ("cp-restricted-warn", "Plugins are third-party code. Turn restricted mode off only for plugins you trust."),
            ("cp-browse", "Browse"),
            ("cp-community-list", "Community plugin list"),
            ("cp-community-list-desc", "Find plugins in the public community list, then install, update or remove them here."),
            ("cp-installed", "Installed plugins"),
            ("cp-review-allow", "Review and allow"),
            ("cp-revoke", "Revoke"),
            ("cp-allowed", "Allowed programs"),
            ("cp-allowed-note", crate::consent::ALWAYS_NOTE),
            ("canvas-set-loc", "Default location for new canvas files"),
            ("daily-set-date", "Date format"),
            ("fr-set-view", "View"),
            ("keychain-title", "Secrets"),
            ("keychain-empty", "No secrets yet. Use + to add one."),
            ("keychain-find-ph", "Find secret..."),
            ("props-title", "Properties"),
            ("props-type-aliases", "Aliases"),
            ("ui-untitled", "Untitled"),
            ("set-general-version-action", "Check for updates"),
            ("set-general-help-action", "Open"),
            ("set-general-your-account-o-log-in", "Log in"),
            ("set-general-your-account-o-sign-up", "Sign up"),
            ("set-appearance-custom-app-icon-o-choose", "Choose"),
            ("set-appearance-window-corners-o-round", "Round"),
            ("set-appearance-window-corners-o-edgy", "Edgy"),
            ("set-editor-default-view-for-new-tabs-o-editing-view", "Editing view"),
            ("set-editor-default-editing-mode-o-live-preview", "Live Preview"),
            ("set-editor-properties-in-document-o-visible", "Visible"),
            ("set-editor-properties-in-document-o-hidden", "Hidden"),
            ("set-editor-properties-in-document-o-source", "Source"),
            ("set-fileslinks-default-file-to-open-o-last-opened", "Last opened"),
            ("set-fileslinks-default-location-for-new-notes-o-vault-folder", "Vault folder"),
            ("set-fileslinks-default-location-for-new-attachments-o-vault-folder", "Vault folder"),
            ("set-fileslinks-new-link-format-o-shortest-path-when-possible", "Shortest path when possible"),
            ("set-fileslinks-rebuild-vault-cache-o-rebuild", "Rebuild"),
        ];
        for (id, want) in pairs {
            assert_eq!(en(id, &[]).as_deref(), Some(*want), "{id} English fallback");
            for (code, _, _) in LANGS {
                let s = format_in(code, id, &[]).unwrap_or_else(|| panic!("{code}: missing {id}"));
                assert!(!s.is_empty(), "{code}: empty {id}");
                assert_eq!(format_in(code, id, &[]).as_deref(), Some(s.as_str()), "{code}: unformattable {id}");
            }
        }
        let snip = format_in("it", "set-appearance-css-snippets-enabled-one", &[("count", "1")]).unwrap();
        assert!(snip.contains('1') && snip != "1 enabled", "Italian snippet count must be localized: {snip:?}");
        let main = include_str!("../../ui/main.js");
        assert!(main.contains("I18N.tk(\"ui-untitled\", \"Untitled\")"), "new files must use the localized default stem");
        assert!(main.contains("const sValT = (r, v) => I18N.tk("), "settings option values must translate through sValT");
        assert!(main.contains("const sActT = r => I18N.tk("), "settings action labels must translate through sActT");
        let it = format_in("it", "ui-untitled", &[]).unwrap();
        assert_eq!(it, "Senza titolo", "the Italian default note name");
        assert_eq!(format_in("it", "menu-backlinks-in-document", &[]).as_deref(), Some("Collegamenti in entrata nel documento"), "backlinks keep their direction");
        assert_eq!(format_in("it", "menu-source-mode", &[]).as_deref(), Some("Modalità Sorgente"), "source mode names the editing mode");
    }

    #[test]
    fn reported_delete_hotkeys_and_sidebar_strings_are_localized() {
        let pairs: &[(&str, &str)] = &[
            ("del-will-move-to-trash", "It will be moved to .trash in this vault."),
            ("del-no-other-note-links", "No other note links to it."),
            ("hk-filter", "Filter..."),
            ("hk-all", "All"),
            ("hk-assigned", "Assigned"),
            ("hk-mine", "Assigned by me"),
            ("hk-unassigned", "Unassigned"),
            ("hk-press", "Press hotkey..."),
            ("hk-blank", "Blank"),
            ("hk-customize", "Customize this command"),
            ("ui-ribbon-canvas", "Create new canvas"),
            ("ui-ribbon-workspaces", "Manage workspace layouts"),
            ("ui-ribbon-daily", "Open today's daily note"),
            ("ui-ribbon-audio", "Start/stop recording"),
            ("ui-recording-stop", "Stop recording"),
            ("ui-recording", "Recording"),
            ("ui-bm-filter", "Show search filter (not available yet: the bookmarks pane has no filter)"),
            ("ui-bm-filter-say", "Show search filter: not available yet — the bookmarks pane has no filter"),
        ];
        for (id, want) in pairs {
            assert_eq!(en(id, &[]).as_deref(), Some(*want), "{id} English fallback");
            for (code, _, src) in LANGS {
                let s = format_in(code, id, &[]).unwrap_or_else(|| panic!("{code}: missing {id}"));
                assert!(!s.is_empty(), "{code}: empty {id}");
                assert!(src.contains(&format!("{id} =")), "{code}: {id} missing from the locale file");
            }
        }
        let sentence = |files: &str, lines: &str| {
            let id = match (files == "1", lines == "1") {
                (true, true) => "del-links-break-one-one",
                (true, false) => "del-links-break-one-other",
                (false, true) => "del-links-break-other-one",
                (false, false) => "del-links-break-other-other",
            };
            format_in("en", id, &[("files", files), ("lines", lines)]).unwrap()
        };
        assert_eq!(sentence("4", "2"), "Its links break in 4 notes (2 lines). Those notes are not edited — their links go faded.");
        assert_eq!(sentence("1", "1"), "Its links break in 1 note (1 line). Those notes are not edited — their links go faded.");
        let it = format_in("it", "del-links-break-one-other", &[("files", "1"), ("lines", "2")]).unwrap();
        assert!(it.contains("righe") && it.contains("non vengono modificate"), "Italian delete warning: {it:?}");
        let conflicts = format_in("it", "hk-conflicts", &[("count", "3")]).unwrap();
        assert_eq!(conflicts, "Conflitti 3");
        assert_eq!(format_in("it", "ui-ribbon-canvas", &[]).as_deref(), Some("Crea nuova lavagna"));
        let main = include_str!("../../ui/main.js");
        for needle in [
            "chT(\"del-no-other-note-links\"",
            "chT(\"del-will-move-to-trash\"",
            "chT(\"hk-filter\"",
            "chT(\"hk-conflicts\"",
            "chT(\"hk-press\"",
            "chT(\"hk-blank\"",
            "chT(\"hk-customize\"",
            "chT(\"ui-ribbon-canvas\"",
            "chT(\"ui-ribbon-workspaces\"",
            "chT(\"ui-ribbon-daily\"",
            "chT(\"ui-ribbon-audio\"",
            "chT(\"ui-bm-filter-say\"",
        ] {
            assert!(main.contains(needle), "main.js must translate through {needle}");
        }
        let html = include_str!("../../ui/index.html");
        for needle in [
            "data-i18n=\"menu-delete-file\"",
            "data-i18n=\"tpl-cancel\"",
            "data-i18n=\"menu-delete\"",
            "data-i18n-title=\"menu-new-group\"",
            "data-i18n-title=\"ui-bm-filter\"",
        ] {
            assert!(html.contains(needle), "index.html must mark the static label with {needle}");
        }
    }

    #[test]
    fn commands_are_extracted() {
        let js = include_str!("../../ui/main.js");
        let start = js.find("\nconst CMDS = [\n").expect("CMDS registry");
        let end = start + js[start..].find("\n].map(").expect("CMDS end");
        let mut n = 0;
        let mut bad = vec![];
        for l in js[start..end].lines() {
            let l = l.trim_start();
            let Some(rest) = l.strip_prefix("[\"") else { continue };
            let Some((id, rest)) = rest.split_once('"') else { continue };
            let rest = rest.trim_start_matches(|c: char| c == ',' || c == ' ');
            let Some(rest) = rest.strip_prefix('"') else { continue };
            let Some((name, _)) = rest.split_once('"') else { continue };
            n += 1;
            let k = format!("cmd-{}", slug(id));
            if en(&k, &[]).as_deref() != Some(name) {
                bad.push(format!("{k} != {name:?}"));
            }
        }
        for t in 1..=8 {
            let k = format!("cmd-workspace-goto-tab-{t}");
            if en(&k, &[]) != Some(format!("Go to tab #{t}")) {
                bad.push(k);
            }
        }
        assert!(n > 50, "only {n} registry rows found");
        assert!(bad.is_empty(), "commands not extracted: {bad:?}");
    }

    #[test]
    fn menu_titles_are_extracted() {
        let files = [
            include_str!("../../ui/main.js"),
            include_str!("../../ui/edmenu.js"),
            include_str!("../../ui/props.js"),
            include_str!("../../ui/plugins/canvas-menus.js"),
            include_str!("../../ui/plugins/canvas-edges.js"),
        ];
        let mut n = 0;
        let mut bad = vec![];
        for src in files {
            for part in src.split("I18N.m(\"").skip(1) {
                let Some((lit, tail)) = part.split_once('"') else { continue };
                assert!(tail.starts_with(')'), "I18N.m takes one plain literal, got {lit:?}{}", &tail[..tail.len().min(20)]);
                n += 1;
                let k = format!("menu-{}", slug(lit));
                if en(&k, &[]).as_deref() != Some(lit) {
                    bad.push(format!("{k} != {lit:?}"));
                }
            }
        }
        assert!(n > 150, "only {n} menu call sites found");
        assert!(bad.is_empty(), "menu titles not extracted: {bad:?}");
    }

    /// The editor Paragraph submenu's six headings are real translated rows, each
    /// with its own id (menu-heading-1..6), in every supported locale, and the
    /// six labels are distinct so the list never shows six identical words.
    #[test]
    fn heading_menu_rows_exist_and_are_distinct_in_every_locale() {
        let mut bad = vec![];
        for (lang, _, _) in LANGS {
            let mut seen = Vec::new();
            for n in 1..=6 {
                let id = format!("menu-heading-{n}");
                let got = tr(lang, &id, &[]);
                if got == id || got.trim().is_empty() {
                    bad.push(format!("{lang} {id}: missing or falls back to id ({got:?})"));
                }
                if *lang == "en" && got != format!("Heading {n}") {
                    bad.push(format!("en {id}: {got:?} != Heading {n}"));
                }
                if seen.contains(&got) {
                    bad.push(format!("{lang} {id}: duplicate label {got:?}"));
                }
                seen.push(got);
            }
        }
        assert!(bad.is_empty(), "heading row translations:\n{}", bad.join("\n"));
    }

    /// app-i18n phase B: the RTL set is exactly ar fa he ur; LTR languages never get dir=rtl;
    /// the webview takes the set from the boot data (one source) and sets/clears <html dir>
    #[test]
    fn rtl_languages_get_dir_rtl_and_ltr_ones_none() {
        for c in ["ar", "fa", "he", "ur"] {
            assert!(is_rtl(c), "{c} must be RTL");
        }
        assert_eq!(RTL.len(), 4);
        for (c, _, _) in LANGS.iter().filter(|l| !RTL.contains(&l.0)) {
            assert!(!is_rtl(c), "{c} must stay LTR");
        }
        assert!(!is_rtl("auto") && !is_rtl("") && !is_rtl("arz") && !is_rtl("AR"));
        let js = include_str!("../../ui/i18n.js");
        assert!(js.contains("new Set(Array.isArray(boot.rtl) ? boot.rtl : [])"), "ui/i18n.js must take the RTL set from the boot data");
        assert!(js.contains("setAttribute(\"dir\", \"rtl\")") && js.contains("removeAttribute(\"dir\")"), "ui/i18n.js must set AND clear <html dir>");
    }

    /// app-i18n phase B: the editor's direction follows the NOTE text, never <html dir>: every
    /// main editor carries Ed.bidiExt (editor dir from the note's first strong character, dir=auto
    /// per line + per-line direction only for notes with RTL text, fence rows LTR); code, paths and
    /// shortcuts stay LTR-isolated in style.css
    #[test]
    fn editor_direction_follows_the_note_not_the_ui() {
        let ed = include_str!("../../ui/editor.js");
        assert!(ed.contains("      Ed.bidiExt(),   //"), "the main editor extensions must include Ed.bidiExt()");
        assert!(ed.contains("EditorView.editorAttributes.compute([\"doc\"], s => { const d = Ed.noteDir(s.doc);"), "editor dir from the note");
        assert!(ed.contains("EditorView.perLineTextDirection.compute([\"doc\"], s => Ed.hasRtl(s.doc))"), "per-line direction for RTL notes");
        assert!(ed.contains("Decoration.line({ attributes: { dir: \"auto\" } })") && ed.contains("(frs.has(ln.number) ? LTR : AUTO)"), "lines auto, fences ltr");
        assert!(ed.contains("if (!Ed.hasRtl(doc)) return Decoration.none;"), "notes without RTL text get no line attribute (LTR unchanged)");
        assert!(!ed.contains("documentElement.dir") && !ed.contains("getAttribute(\"dir\")"), "the editor must not read the UI direction");
        let css = include_str!("../../ui/style.css");
        assert!(css.contains("[dir=\"rtl\"] .mhint, [dir=\"rtl\"] .hkkey { direction: ltr; unicode-bidi: isolate }"), "shortcuts/paths isolated");
        assert!(css.contains("[dir=\"rtl\"] #apath, [dir=\"rtl\"] #p-path, [dir=\"rtl\"] #bme-path { direction: ltr }"), "path fields LTR");
        assert!(css.contains(".cm-editor[dir=\"rtl\"] .code, .cm-line[dir] .code { direction: ltr; unicode-bidi: isolate }"), "inline code isolated");
    }

    /// app-i18n phase B (coordinator steer): placeables are bidi-isolated (FSI U+2068 .. PDI
    /// U+2069) in RTL languages ONLY, on both sides; every LTR language (English first) formats
    /// without a single isolation mark, so English stays byte-identical to its literals
    #[test]
    fn placeables_are_isolated_in_rtl_languages_only() {
        let fmt = |lang: &str| {
            let b = bundle_of(lang, "m = a { $n } b\n".to_string()).unwrap_or_else(|| panic!("{lang}"));
            let mut fa = FluentArgs::new();
            fa.set("n", FluentValue::from("x.md"));
            let mut errs = vec![];
            let s = b.format_pattern(b.get_message("m").unwrap().value().unwrap(), Some(&fa), &mut errs).into_owned();
            assert!(errs.is_empty(), "{lang}: {errs:?}");
            s
        };
        for c in RTL {
            assert_eq!(fmt(*c), "a \u{2068}x.md\u{2069} b", "{c} must isolate placeables");
        }
        let marks = ['\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'];
        for (c, _, _) in LANGS.iter().filter(|l| !is_rtl(l.0)) {
            assert_eq!(fmt(*c), "a x.md b", "{c} must not isolate");
        }
        // a real English message with a placeable, through tr(): byte-identical, no marks
        let s = tr("en", "update-none", &[("v", "1.2.3")]);
        assert!(s.contains("1.2.3") && !s.contains(marks), "{s:?}");
        let js = include_str!("../../ui/i18n.js");
        assert!(js.contains("new FB.FluentBundle(code, { useIsolating: RTL.has(code) })"), "ui/i18n.js must isolate exactly the RTL set");
        assert!(!js.contains("useIsolating: false") && !js.contains("useIsolating: true"), "one useIsolating rule in ui/i18n.js");
    }

    /// the native consent dialogs are built from English constants and must stay that way while
    /// RTL languages isolate placeables: consent_dialog_win.rs display_text deliberately shows
    /// bidi controls as visible escapes (anti-spoofing), so Fluent output with FSI/PDI would reach
    /// the user as "\u{2068}" garbage. Translating these dialogs needs a non-isolating path first.
    #[test]
    fn consent_text_never_goes_through_fluent() {
        let srcs = [
            ("consent.rs", include_str!("consent.rs")),
            ("consent_dialog_win.rs", include_str!("consent_dialog_win.rs")),
            // the Settings › Security weaken texts become consent bodies (consent::security_*_question)
            ("security.rs", include_str!("security.rs")),
        ];
        for (name, src) in srcs {
            assert!(!src.contains("i18n::"), "{name} calls i18n: see the module doc on isolation marks");
        }
    }

    #[test]
    fn native_names_match_the_issue_list() {
        let names: Vec<_> = LANGS.iter().map(|l| l.1).collect();
        assert_eq!(
            names,
            [
                "English", "中文", "한국어", "Русский", "Español", "日本語", "Français", "Italiano", "Deutsch", "Türkçe",
                "Tiếng Việt", "ไทย", "Bahasa Indonesia", "हिन्दी", "Português (Brasil)", "العربية", "فارسی", "עברית", "اردو",
            ]
        );
    }

    #[test]
    fn system_lang_follows_posix_precedence() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|p| p.0 == k).map(|p| p.1.to_string())
        };
        assert_eq!(system_lang_from(env(&[("LANG", "ja_JP.UTF-8")])), "ja");
        assert_eq!(system_lang_from(env(&[("LANG", "ja_JP.UTF-8"), ("LC_MESSAGES", "ru_RU.UTF-8")])), "ru");
        assert_eq!(system_lang_from(env(&[("LANG", "ja_JP.UTF-8"), ("LC_ALL", "es_ES.UTF-8")])), "es");
        assert_eq!(system_lang_from(env(&[("LC_ALL", ""), ("LANG", "ko_KR.UTF-8")])), "ko");
        assert_eq!(system_lang_from(env(&[("LANG", "zh_CN.UTF-8")])), "zh-CN");
        assert_eq!(system_lang_from(env(&[("LANG", "C.UTF-8")])), "en");
        // a language we ship no table for (Portuguese) falls back to English
        assert_eq!(system_lang_from(env(&[("LANG", "nl_NL.UTF-8")])), "en");
        // the website languages added after the first six, by their usual POSIX locales
        let lang_is = |v: &str| system_lang_from(|k: &str| (k == "LANG").then(|| v.to_string()));
        for (posix, code) in [
            ("fr_FR.UTF-8", "fr"),
            ("fr_CA.UTF-8", "fr"),
            ("it_IT.UTF-8", "it"),
            ("de_DE.UTF-8", "de"),
            ("de_AT.UTF-8", "de"),
            ("tr_TR.UTF-8", "tr"),
            ("vi_VN.UTF-8", "vi"),
            ("th_TH.UTF-8", "th"),
            ("id_ID.UTF-8", "id"),
            ("in_ID.UTF-8", "id"),
            ("hi_IN.UTF-8", "hi"),
            ("pt_BR.UTF-8", "pt-BR"),
            ("pt_PT.UTF-8", "pt-BR"),
            ("ar_EG.UTF-8", "ar"),
            ("ar_SA.UTF-8", "ar"),
            ("fa_IR.UTF-8", "fa"),
            ("he_IL.UTF-8", "he"),
            ("iw_IL.UTF-8", "he"),
            ("ur_PK.UTF-8", "ur"),
            ("ur_IN.UTF-8", "ur"),
        ] {
            assert_eq!(lang_is(posix), code, "{posix}");
        }
        for (tag, code) in [
            ("fr-CH", "fr"),
            ("it-CH", "it"),
            ("de-CH", "de"),
            ("tr", "tr"),
            ("vi-VN", "vi"),
            ("th-TH", "th"),
            ("id", "id"),
            ("in", "id"),
            ("hi-IN", "hi"),
            ("pt-BR", "pt-BR"),
            ("pt-PT", "pt-BR"),
            ("pt", "pt-BR"),
            ("ar-AE", "ar"),
            ("fa-AF", "fa"),
            ("he-IL", "he"),
            ("iw", "he"),
            ("ur-PK", "ur"),
        ] {
            assert_eq!(match_tag(tag), Some(code), "{tag}");
        }
        // whole primary subtag only: Hiligaynon (hil) and Tigrinya (ti) are not hi / th
        assert_eq!(match_tag("hil_PH.UTF-8"), None);
        assert_eq!(match_tag("ti_ER"), None);
        assert_eq!(match_tag("ptx"), None); // whole subtag: not Portuguese
        assert_eq!(match_tag("arz_EG"), None); // Egyptian Arabic (arz) is its own primary subtag, not ar
        assert_eq!(match_tag("hil"), None);
        assert_eq!(system_lang_from(env(&[])), "en");
        assert_eq!(match_tag("zh-Hans-CN"), Some("zh-CN"));
        assert_eq!(match_tag("sr@latin"), None);
    }

    #[test]
    fn missing_message_falls_back_to_english_then_the_id() {
        assert_eq!(tr("ja", "no-such-message-220", &[]), "no-such-message-220");
        assert_eq!(tr("xx", "language-auto", &[]), tr("en", "language-auto", &[]));
        assert_eq!(resolve("ja"), "ja");
        assert_eq!(resolve("xx"), "en");
        assert!(valid_setting("auto") && valid_setting("zh-CN") && !valid_setting("pt"));
        for (code, _, _) in LANGS {
            assert!(valid_setting(code), "{code}");
            assert_eq!(resolve(code), *code);
        }
    }

    #[test]
    fn translator_preview_replaces_one_language_never_english() {
        let d = std::env::temp_dir().join(format!("i18n-ovr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for l in ["ja", "en"] {
            std::fs::create_dir_all(d.join(l)).unwrap();
            std::fs::write(d.join(l).join("main.ftl"), "snav-general = DRAFT\n").unwrap();
        }
        assert_eq!(source_from("ja", Some(&d)).unwrap(), "snav-general = DRAFT\n");
        assert_eq!(source_from("en", Some(&d)).unwrap(), ftl("en").unwrap());
        assert_eq!(source_from("ko", Some(&d)).unwrap(), ftl("ko").unwrap());   // no file -> embedded
        assert_eq!(source_from("ja", None).unwrap(), ftl("ja").unwrap());
        assert!(source_from("../ja", Some(&d)).is_none());                       // not one of our codes
        let _ = std::fs::remove_dir_all(&d);
    }
    /* agent access: Settings › Agent access (ui/agent.js) paints every string through
       I18N.tk("agent-…", English): each id exists in en (and so, by the key-set test, in every
       locale) and a literal English fallback equals the en message, so English stays as written.
       The page shows no toast or notification for agent activity (design: no pop-ups). */
    #[test]
    fn agent_access_page_strings_are_extracted_and_it_raises_no_toast() {
        let js = include_str!("../../ui/agent.js");
        let mut n = 0;
        let mut bad = vec![];
        for part in js.split("tr(\"agent-").skip(1) {
            let Some((id, tail)) = part.split_once('"') else { continue };
            let id = format!("agent-{id}");
            n += 1;
            let Some(want) = en(&id, &[]).or_else(|| format_in("en", &id, &[("n", "N"), ("error", "E"), ("program", "P"), ("name", "N"), ("v", "V"), ("path", "P"), ("addr", "A"), ("range", "R"), ("date", "D")])) else {
                bad.push(format!("{id}: not in en"));
                continue;
            };
            // a plain literal fallback (no concatenation) must be the en text
            if let Some(lit) = tail.strip_prefix(", \"") {
                if let Some((f, rest)) = lit.split_once('"') {
                    if rest.starts_with(')') && f != want {
                        bad.push(format!("{id}: {f:?} != {want:?}"));
                    }
                }
            }
        }
        assert!(n > 30, "only {n} strings found in ui/agent.js");
        assert!(bad.is_empty(), "{bad:?}");
        let nav = include_str!("../../ui/plugins/settings.js");
        // #562: the core plugin is named "MCP" (Core plugins row + settings tab) with a one-line description
        assert!(nav.contains("I18N.tk(\"agent-nav\", \"MCP\")") && en("agent-nav", &[]).as_deref() == Some("MCP"));
        let desc = en("agent-core-desc", &[]).expect("agent-core-desc in en");
        assert!(nav.contains(&format!("I18N.tk(\"agent-core-desc\", CORE_DESC[id][1])")) && nav.contains(&format!("[\"MCP\", \"{desc}\"]")));
        assert!(desc.chars().count() <= 60, "{desc}");
        for t in ["say(", "Notice(", "Notification", "toast(", "notify("] {
            assert!(!js.contains(t), "ui/agent.js calls {t}");
        }
    }
    /* agent-core: the Agent sidebar (ui/agentchat.js) and Settings › Agent (ui/agentchat-settings.js)
       paint every string through tr("agc-…" / "acs-…" / "agent-…", English): each id is in en (so, by
       the key-set test, in every locale) and a plain literal fallback equals the en message. The
       Core plugins row (ui/plugins/settings.js) is named through agc-nav / agc-core-desc. */
    #[test]
    fn agent_chat_strings_are_extracted() {
        let args: &[(&str, &str)] = &[("n", "N"), ("error", "E"), ("name", "N"), ("v", "V"), ("path", "P"), ("date", "D"), ("vault", "V"), ("text", "T")];
        let (mut n, mut bad) = (0, vec![]);
        for (file, js) in [("agentchat.js", include_str!("../../ui/agentchat.js")), ("agentchat-settings.js", include_str!("../../ui/agentchat-settings.js")), ("agentcomplete.js", include_str!("../../ui/agentcomplete.js"))] {
            for pre in ["agc-", "acs-", "agent-"] {
                for part in js.split(&format!("tr(\"{pre}")).skip(1) {
                    let Some((id, tail)) = part.split_once('"') else { continue };
                    let id = format!("{pre}{id}");
                    n += 1;
                    let Some(want) = en(&id, &[]).or_else(|| format_in("en", &id, args)) else {
                        bad.push(format!("{file} {id}: not in en"));
                        continue;
                    };
                    if let Some(lit) = tail.strip_prefix(", \"") {
                        if let Some((f, rest)) = lit.split_once('"') {
                            if rest.starts_with(')') && !f.contains('\\') && f != want {
                                bad.push(format!("{file} {id}: {f:?} != {want:?}"));
                            }
                        }
                    }
                }
            }
        }
        assert!(n > 80, "only {n} strings found in the Agent UI");
        assert!(bad.is_empty(), "{bad:?}");
        let nav = include_str!("../../ui/plugins/settings.js");
        assert!(nav.contains("I18N.tk(\"agc-nav\", \"Agent\")") && en("agc-nav", &[]).as_deref() == Some("Agent"));
        let desc = en("agc-core-desc", &[]).expect("agc-core-desc in en");
        assert!(nav.contains(&format!("\"agent-chat\": [\"Agent\", \"{desc}\"]")), "CORE_DESC agent-chat must be the en text");
    }
    #[test]
    fn base_color_scheme_options_are_in_every_locale_and_match_the_english_fallback() {
        // #643: ui/main.js baseSchemeLabel -> I18N.tk("set-appearance-base-color-scheme-o-<k>", <English>)
        let js = include_str!("../../ui/main.js");
        assert!(js.contains("I18N.tk(\"set-appearance-base-color-scheme-o-\" + m[0], m[1])"), "baseSchemeLabel no longer translates");
        for (k, lit) in [("system", "Adapt to system"), ("light", "Light"), ("dark", "Dark")] {
            let id = format!("set-appearance-base-color-scheme-o-{k}");
            assert!(js.contains(&format!("[\"{k}\", \"{lit}\"]")), "BASE_SCHEMES lost {k}");
            assert_eq!(en(&id, &[]).as_deref(), Some(lit), "{id}");
            for (code, _, _) in LANGS {
                let t = format_in(code, &id, &[]).unwrap_or_else(|| panic!("{code}: no {id}"));
                assert!(!t.trim().is_empty(), "{code} {id} empty");
                if *code != "en" {
                    assert_ne!(Some(&t), en(&id, &[]).as_ref(), "{code} {id} is the English text");
                }
            }
        }
    }
    /* fold-heading: the arrow's aria-label / title and the collapsed-section marker go through
       Ed.hfTx(id, English) in ui/editor.js and ui/main.js. Every id is in en with the literal
       fallback as its text (so English stays as written), every locale translates it (not the
       English copied over) and the four fold commands are translated in every locale too. */
    #[test]
    fn fold_heading_strings_are_in_every_locale_and_match_the_english_fallback() {
        let srcs = [include_str!("../../ui/editor.js"), include_str!("../../ui/main.js")];
        let mut seen = std::collections::BTreeSet::new();
        for js in srcs {
            for part in js.split("Ed.hfTx(\"edfold-").skip(1) {
                let (id, tail) = part.split_once('"').expect("id");
                let id = format!("edfold-{id}");
                let lit = tail.strip_prefix(", \"").and_then(|t| t.split_once("\")")).map(|(f, _)| f).expect("literal fallback");
                assert_eq!(en(&id, &[]).as_deref(), Some(lit), "{id}");
                seen.insert(id);
            }
        }
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), ["edfold-fold", "edfold-folded", "edfold-unfold"]);
        let ids = ["edfold-fold", "edfold-unfold", "edfold-folded", "cmd-editor-fold-all", "cmd-editor-unfold-all", "cmd-editor-fold-more", "cmd-editor-fold-less"];
        for (code, _, _) in LANGS {
            for id in ids {
                let t = format_in(code, id, &[]).unwrap_or_else(|| panic!("{code}: no {id}"));
                assert!(!t.trim().is_empty(), "{code} {id} empty");
                if *code != "en" {
                    assert_ne!(Some(&t), en(id, &[]).as_ref(), "{code} {id} is the English text");
                }
            }
        }
    }
    /* #727: Settings › Licenses paints every string through tr("lic-…", English) (ui/licenses.js) and its nav
       entry through nk("snav-licenses", …): each fallback is the en message, and no locale carries the English text */
    #[test]
    fn licenses_page_strings_are_extracted_and_translated() {
        let js = include_str!("../../ui/licenses.js");
        let args: &[(&str, &str)] = &[("n", "7"), ("error", "E")];
        for (id, lit) in [("lic-intro", None), ("lic-search", None), ("lic-none", None), ("lic-count", Some("Components: ")), ("lic-error", Some("The licenses could not be read: "))] {
            let want = format_in("en", id, args).unwrap_or_else(|| panic!("no en {id}"));
            let lit = lit.unwrap_or(want.as_str());
            assert!(want.starts_with(lit) && js.contains(&format!("tr(\"{id}\", \"{lit}\"")), "{id}: the fallback in ui/licenses.js is not {want:?}");
        }
        assert!(include_str!("../../ui/plugins/settings.js").contains("nk(\"snav-licenses\", \"Licenses\")"));
        for id in ["snav-licenses", "lic-intro", "lic-search", "lic-count", "lic-none", "lic-error"] {
            for (code, _, _) in LANGS.iter().filter(|l| l.0 != "en") {
                let t = format_in(code, id, args).unwrap_or_else(|| panic!("{code}: no {id}"));
                assert_ne!(Some(t), format_in("en", id, args), "{code} {id} is the English text");
            }
        }
    }
    /* app-i18n (operator option A): Settings › Security paints every string through I18N
       (ui/security.js st("sec-…", args, English)). Each toggle name sec-<field lowercased> is the
       en text of security.rs FIELDS, each description sec-<field>-desc the en text of GROUPS,
       each section heading and literal fallback the en message, so English stays as written. */
    #[test]
    fn security_page_strings_are_extracted() {
        let js = include_str!("../../ui/security.js");
        let mut bad = vec![];
        for (f, _, _, name) in crate::security::FIELDS {
            let id = format!("sec-{}", f.to_lowercase());
            if en(&id, &[]).as_deref() != Some(*name) {
                bad.push(format!("{id} != {name:?} (got {:?})", en(&id, &[])));
            }
        }
        let g = js.find("  const GROUPS = [").expect("GROUPS");
        let gb = &js[g..g + js[g..].find("\n  ];\n").expect("GROUPS end")];
        let mut rows = 0;
        for l in gb.lines() {
            let l = l.trim_start().trim_start_matches("[null, [");
            if let Some(h) = l.strip_prefix("[\"").and_then(|r| r.strip_suffix("\", [")) {
                let sec = js.find(&format!("\"{h}\": \"sec-section-")).map(|i| &js[i + h.len() + 5..]).and_then(|r| r.split_once('"')).map(|x| x.0);
                match sec {
                    Some(id) if en(id, &[]).as_deref() == Some(h) => {}
                    _ => bad.push(format!("section {h:?} has no sec-section-* id with that en text")),
                }
                continue;
            }
            let Some(r) = l.strip_prefix("[\"") else { continue };
            let Some((f, r)) = r.split_once("\", ") else { continue };
            let Some(desc) = r.split_once(", \"").and_then(|x| x.1.rsplit_once("\"]")).map(|x| x.0) else { continue };
            rows += 1;
            let id = format!("sec-{}-desc", f.to_lowercase());
            if en(&id, &[]).as_deref() != Some(desc) {
                bad.push(format!("{id} != GROUPS text {desc:?}"));
            }
        }
        assert_eq!(rows, crate::security::FIELDS.len() - 1, "GROUPS rows parsed (every field but lockdownClipboard, a sub-option of lockdown)");
        let mut n = 0;
        for part in js.split("st(\"").skip(1) {
            let Some((id, tail)) = part.split_once('"') else { continue };
            if !id.starts_with("sec-") || id.ends_with('-') {
                continue;
            }
            n += 1;
            let Some(want) = en(id, &[]).or_else(|| format_in("en", id, &[("name", "N"), ("error", "E"), ("files", "F")])) else {
                bad.push(format!("{id}: not in en"));
                continue;
            };
            if let Some(lit) = tail.strip_prefix(", null, \"") {
                if let Some((s, rest)) = lit.split_once('"') {
                    if rest.starts_with(')') && s != want {
                        bad.push(format!("{id}: {s:?} != {want:?}"));
                    }
                }
            }
        }
        assert!(n >= 20, "only {n} sec-* strings found in ui/security.js");
        // the constants that feed st(): the lockdown confirm and the "Forced … by <why>" names
        let ld = en("sec-ld-breaks", &[]).unwrap();
        assert!(js.contains(&format!("const LD_BREAKS = \"{ld}\";")), "LD_BREAKS is not the en sec-ld-breaks");
        for id in ["sec-lockdown", "sec-why-offline", "sec-canvas", "sec-why-restart"] {
            let want = en(id, &[]).unwrap();
            assert!(js.contains(&format!("[\"{id}\", \"{want}\"]")), "WHY_EN {id} is not the en text {want:?}");
        }
        let nav = include_str!("../../ui/plugins/settings.js");
        for (id, s) in [("snav-security", "Security"), ("snav-core", "Core plugins"), ("snav-community", "Community plugins"), ("snavh-core-plugins", "Core plugins"), ("snavh-community-plugins", "Community plugins")] {
            assert!(nav.contains(&format!("nk(\"{id}\", \"{s}\")")), "settings.js nav does not paint {id}");
            assert_eq!(en(id, &[]).as_deref(), Some(s), "{id}");
        }
        assert!(bad.is_empty(), "{} Security page strings not extracted:\n{}", bad.len(), bad.join("\n"));
    }

    /* coordinator (08:43Z): a string that names a settings path (X › Y › Z) uses the SAME words
       its own locale uses for X, Y and Z. PATHS declares, per message, the ids of its components;
       every en message containing "›" must be declared here, and in every language the message
       contains tr(component ids) joined by " › " (a translated page label = a translated path). */
    const PATHS: &[(&str, &[&str])] = &[
        ("excal-img-media-off", &["settings-name", "snav-security", "sec-vaultmedia"]),
        ("sec-lockdown-marker-title", &["settings-name", "snav-security", "sec-lockdown"]),
        // goal bases-p2: "Settings › Core plugins", "Settings › Bases" (Bases is a name) and the Security switch
        ("bases-off", &["settings-name", "snav-core"]),
        ("bases-img-blocked-hint", &["settings-name"]),
        ("bases-set-net-forced", &["settings-name", "snav-security", "sec-remotemedia"]),
        // "Lockdown mode › also turn off the clipboard": a sub-option of Lockdown mode
        ("sec-lockdownclipboard", &["sec-lockdown"]),
    ];
    #[test]
    fn path_references_use_the_same_locale_labels_as_the_ids_they_name() {
        let src = ftl("en").unwrap();
        for l in src.lines().filter(|l| !l.starts_with('#') && l.contains(" = ") && l.contains('›')) {
            let id = l.split(" = ").next().unwrap();
            assert!(PATHS.iter().any(|p| p.0 == id), "en {id} names a settings path but is not in PATHS");
        }
        let mut bad = vec![];
        for lang in LANGS.iter().map(|l| l.0) {
            for (msg, comps) in PATHS {
                let have = tr(lang, msg, &[]);
                let want = comps.iter().map(|c| tr(lang, c, &[])).collect::<Vec<_>>().join(" › ");
                let want = if comps.len() == 1 { format!("{want} › ") } else { want };
                if !have.contains(&want) {
                    bad.push(format!("{lang} {msg}: {have:?} lacks {want:?}"));
                }
            }
        }
        assert!(bad.is_empty(), "{} path references disagree with their labels:\n{}", bad.len(), bad.join("\n"));
    }

    #[test]
    fn callout_comment_and_footnote_are_three_distinct_words_in_every_locale() {
        // three different editor insertions; one shared word makes the Insert menu ambiguous
        let mut bad = vec![];
        for lang in LANGS.iter().map(|l| l.0) {
            let w = ["menu-callout", "menu-comment", "menu-footnote"].map(|id| tr(lang, id, &[]));
            if w[0] == w[1] || w[0] == w[2] || w[1] == w[2] {
                bad.push(format!("{lang}: {w:?}"));
            }
        }
        assert!(bad.is_empty(), "callout/comment/footnote collide:\n{}", bad.join("\n"));
    }

    /* #566: the main window chrome is extracted with English byte-identical. Every data-i18n* id in
       ui/index.html exists and its English equals the literal on the same element; every chTitle /
       REMPTY_ID literal in ui/main.js equals its en message; the counted status texts keep their
       English singular/plural forms. */
    fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
        let k = format!(" {name}=\"");
        let i = tag.find(&k)? + k.len();
        tag[i..].split('"').next()
    }
    #[test]
    fn main_window_chrome_is_extracted() {
        let html = include_str!("../../ui/index.html");
        let (mut n, mut bad) = (0, vec![]);
        for seg in html.split('<').skip(1) {
            let (tag, text) = seg.split_once('>').unwrap_or((seg, ""));
            for a in ["title", "placeholder", "aria-label"] {
                if let Some(id) = attr(tag, &format!("data-i18n-{a}")) {
                    n += 1;
                    let lit = attr(tag, a).unwrap_or("");
                    if en(id, &[]).as_deref() != Some(lit) {
                        bad.push(format!("{id} != {a}={lit:?}"));
                    }
                }
            }
            if let Some(id) = attr(tag, "data-i18n") {
                n += 1;
                if en(id, &[]).as_deref() != Some(text) {
                    bad.push(format!("{id} != text {text:?}"));
                }
            }
        }
        assert!(n >= 30, "only {n} extracted chrome strings in ui/index.html");
        let js = include_str!("../../ui/main.js");
        for l in js.lines().filter(|l| l.contains("chTitle(") && !l.trim_start().starts_with("function")) {
            // chTitle(el, c ? "ui-a" : "ui-b", c ? "A" : "B") or chTitle(el, "ui-a", "A")
            let q: Vec<&str> = l.split('"').skip(1).step_by(2).collect();
            // the ids are the "ui-*" strings, the English literals are the LAST as many quoted strings
            let ids: Vec<&str> = q.iter().copied().filter(|s| s.starts_with("ui-")).collect();
            assert!(!ids.is_empty() && q.len() >= 2 * ids.len(), "unpaired chTitle literals: {l}");
            let lits = &q[q.len() - ids.len()..];
            for (id, lit) in ids.iter().zip(lits.iter()) {
                n += 1;
                if en(id, &[]).as_deref() != Some(*lit) {
                    bad.push(format!("{id} != {lit:?} (main.js)"));
                }
            }
        }
        let re = js.split("const REMPTY_ID = {").nth(1).and_then(|s| s.split('}').next()).expect("REMPTY_ID");
        for pair in re.split(',') {
            let q: Vec<&str> = pair.split('"').skip(1).step_by(2).collect();
            if let [lit, id] = q[..] {
                if en(id, &[]).as_deref() != Some(lit) {
                    bad.push(format!("{id} != {lit:?} (REMPTY_ID)"));
                }
            }
        }
        let b = bundle("en").unwrap();
        for (id, one, many) in [("ui-st-backlinks", "backlink", "backlinks"), ("ui-st-words", "word", "words"), ("ui-st-chars", "char", "chars")] {
            for k in [0u32, 1, 2, 1234] {
                // ui/main.js stTxt: <id>-one for 1, <id>-other otherwise (one "id = value" line per form)
                let form = format!("{id}-{}", if k == 1 { "one" } else { "other" });
                let mut fa = FluentArgs::new();
                fa.set("count", FluentValue::from(k.to_string()));
                let mut errs = vec![];
                let s = b.format_pattern(b.get_message(&form).unwrap().value().unwrap(), Some(&fa), &mut errs);
                let want = format!("{k} {}", if k == 1 { one } else { many });
                if !errs.is_empty() || s != want {
                    bad.push(format!("{form} = {s:?}, want {want:?}"));
                }
            }
        }
        assert!(bad.is_empty(), "{} main-window strings drift from English:\n{}", bad.len(), bad.join("\n"));
    }

    /// PDF export errors reach the toast through tr(): every locale has its own
    /// sentence for each, keeps the { $error } detail, and none falls back to
    /// the id (the command once returned hardcoded Italian strings).
    #[test]
    fn pdf_export_errors_are_localized_in_every_language() {
        const WITH_DETAIL: &[&str] = &["pdf-export-error-read", "pdf-export-error-dialog", "pdf-export-error-print", "pdf-export-error-temp", "pdf-export-error-save"];
        const PLAIN: &[&str] = &["pdf-export-error-no-vault", "pdf-export-error-bad-name", "pdf-export-error-timeout", "pdf-export-page-size-letter", "pdf-export-page-size-legal"];
        for (code, _, _) in LANGS {
            for id in WITH_DETAIL {
                let s = format_in(code, id, &[("error", "E-DETAIL")]).unwrap_or_else(|| panic!("{code}: no {id}"));
                assert!(s.contains("E-DETAIL"), "{code} {id} drops the error detail: {s}");
            }
            for id in PLAIN {
                let s = format_in(code, id, &[]).unwrap_or_else(|| panic!("{code}: no {id}"));
                assert!(!s.trim().is_empty() && s != *id, "{code} {id}: {s:?}");
            }
            if *code != "it" {
                assert_ne!(format_in(code, "pdf-export-error-no-vault", &[]), format_in("it", "pdf-export-error-no-vault", &[]), "{code}");
            }
        }
    }

    /// #639: the editor menu's "Search for “…”" row is a real message in every locale, with
    /// the { $text } placeholder (the clipped selection, ui/edmenu.js searchRow), the text
    /// kept exactly once, and not the English sentence outside en. English stays the literal
    /// the row used before (byte-identical label for a short selection).
    #[test]
    fn search_for_selection_row_is_localized_with_its_placeholder_in_every_locale() {
        assert_eq!(format_in("en", "menu-search-for", &[("text", "abc")]).as_deref(), Some("Search for “abc”"));
        for (code, _, src) in LANGS {
            let l = src.lines().find(|l| l.starts_with("menu-search-for = ")).unwrap_or_else(|| panic!("{code}: no menu-search-for"));
            assert!(l.contains("{ $text }"), "{code}: menu-search-for has no {{ $text }} placeholder: {l}");
            let s = format_in(code, "menu-search-for", &[("text", "SEL-639")]).unwrap_or_else(|| panic!("{code}: menu-search-for does not format"));
            assert_eq!(s.matches("SEL-639").count(), 1, "{code}: the selection must appear once: {s}");
            assert!(s.chars().count() > "SEL-639".len() + 2, "{code}: no words around the selection: {s}");
            if *code != "en" {
                assert!(!s.contains("Search for"), "{code}: untranslated: {s}");
            }
        }
    }
    /* goal bases-p3: (locale, id) pairs whose translation is really the English text — "Kanban",
       the "A → Z" arrows, and words such as de "Name" / "Layout" / "Operator", fr "Date", it "Formula" */
    const BASES_SAME_AS_EN: &[(&str, &str)] = &[
        ("ar", "bases-dir-asc"),
        ("ar", "bases-dir-desc"),
        ("de", "bases-view-name"),
        ("de", "bases-view-layout"),
        ("de", "bases-layout-kanban"),
        ("de", "bases-dir-asc"),
        ("de", "bases-dir-desc"),
        ("de", "bases-filter-operator"),
        ("de", "bases-ptype-text"),
        ("de", "bases-summary-max"),
        ("de", "bases-summary-median"),
        ("de", "bases-summary-min"),
        ("de", "bases-new-in"),
        ("es", "bases-layout-kanban"),
        ("es", "bases-dir-asc"),
        ("es", "bases-dir-desc"),
        ("es", "bases-group-manual"),
        ("fa", "bases-dir-asc"),
        ("fa", "bases-dir-desc"),
        ("fr", "bases-layout-kanban"),
        ("fr", "bases-dir-asc"),
        ("fr", "bases-dir-desc"),
        ("fr", "bases-ptype-date"),
        ("fr", "bases-summary-max"),
        ("fr", "bases-summary-min"),
        ("he", "bases-dir-asc"),
        ("he", "bases-dir-desc"),
        ("id", "bases-layout-kanban"),
        ("id", "bases-dir-asc"),
        ("id", "bases-dir-desc"),
        ("id", "bases-group-manual"),
        ("id", "bases-filter-operator"),
        ("id", "bases-hdr-edit-title"),
        ("id", "bases-summary-median"),
        ("id", "bases-summary-min"),
        ("it", "bases-view-layout"),
        ("it", "bases-layout-kanban"),
        ("it", "bases-dir-asc"),
        ("it", "bases-dir-desc"),
        ("it", "bases-formula"),
        ("it", "bases-new-in"),
        ("ja", "bases-dir-asc"),
        ("ja", "bases-dir-desc"),
        ("ko", "bases-dir-asc"),
        ("ko", "bases-dir-desc"),
        ("pt-BR", "bases-view-layout"),
        ("pt-BR", "bases-layout-kanban"),
        ("pt-BR", "bases-dir-asc"),
        ("pt-BR", "bases-dir-desc"),
        ("pt-BR", "bases-group-manual"),
        ("tr", "bases-layout-kanban"),
        ("tr", "bases-dir-asc"),
        ("tr", "bases-dir-desc"),
        ("vi", "bases-layout-kanban"),
        ("vi", "bases-dir-asc"),
        ("vi", "bases-dir-desc"),
        ("zh-CN", "bases-dir-asc"),
        ("zh-CN", "bases-dir-desc"),
    ];


    /// goal bases-p2: every Bases string (table view, toolbar, image placeholders, Settings pane,
    /// creation entry points) is an en message byte-identical to the fallback literal at its call
    /// site, and every locale has it with the same placeables (each appearing once) and its own words.
    #[test]
    fn bases_strings_are_in_every_locale_and_match_the_english_fallback() {
        let srcs = [
            include_str!("../../ui/plugins/bases.js"),
            include_str!("../../ui/plugins/bases-table.js"),
            include_str!("../../ui/plugins/bases-kanban.js"),
            include_str!("../../ui/plugins/bases-toolbar.js"),
            include_str!("../../ui/plugins/bases-cells.js"),
            include_str!("../../ui/plugins/settings.js"),
            include_str!("../../ui/main.js"),
            // P3: the filter operator labels and the summary names come from the engine
            include_str!("bases/filterui.rs"),
            include_str!("bases/query.rs"),
        ]
        .concat();
        // (id, English, placeables, the fallback literal as it appears in the UI source)
        let rows: &[(&str, &str, &[&str], &str)] = &[
            ("bases-core-desc", "Open .base files as a table of your notes and files (read-only for now). Off by default.", &[], "\"Open .base files as a table of your notes and files (read-only for now). Off by default.\""),
            ("bases-off", "Bases is turned off (Settings › Core plugins)", &[], "I18N.tk(\"bases-off\", \"Bases is turned off (Settings › Core plugins)\")"),
            ("bases-create-new", "Create new base", &[], "I18N.tk(\"bases-create-new\", \"Create new base\")"),
            ("cmd-bases-new-file", "Bases: Create new base", &[], "\"Bases: Create new base\""),
            ("bases-tb-sort", "Sort", &[], "\"Sort\", \"arrow-up-down\""),
            ("bases-tb-group", "Group", &[], "\"Group\", \"list-tree\""),
            ("bases-tb-filter", "Filter", &[], "\"Filter\", \"list-filter\""),
            ("bases-tb-properties", "Properties", &[], "\"Properties\", \"list\""),
            ("bases-tb-search", "Search", &[], "\"Search\", \"search\""),
            ("bases-tb-new", "New", &[], "\"New\", \"plus\""),
            ("bases-view-default", "View", &[], "tx(\"bases-view-default\", \"View\")"),
            ("bases-results-one", "1 result", &[], "tx(\"bases-results-one\", \"1 result\")"),
            ("bases-results", "{ $count } results", &["count"], "tx(\"bases-results\", n + \" results\""),
            ("bases-err-at", "{ $text } (line { $line }, column { $n })", &["text", "line", "n"], "e.banner + \" (line \" + e.line + \", column \" + e.col + \")\""),
            ("bases-err-open", "This base could not be opened: { $error }", &["error"], "\"This base could not be opened: \" + errText(e)"),
            ("bases-err-query", "This base could not be queried: { $error }", &["error"], "\"This base could not be queried: \" + errText(e)"),
            ("bases-view-missing", "View \"{ $name }\" not found. Showing \"{ $text }\".", &["name", "text"], "\"View \\\"\" + q.missing + \"\\\" not found. Showing \\\"\" + q.view + \"\\\".\""),
            ("bases-img-blocked-remote", "Remote image blocked", &[], "\"Remote image blocked\""),
            ("bases-img-blocked-outside", "Image outside the vault", &[], "\"Image outside the vault\""),
            ("bases-img-blocked-scheme", "Image not loaded", &[], "\"Image not loaded\""),
            ("bases-img-blocked-missing", "Image not found", &[], "\"Image not found\""),
            ("bases-img-blocked-hint", "Allow remote content in Settings › Bases to load it.", &[], "o.tx(\"bases-img-blocked-hint\", \"Allow remote content in Settings › Bases to load it.\")"),
            ("bases-set-net", "Allow remote content", &[], "xtx(\"bases-set-net\", \"Allow remote content\")"),
            ("bases-set-net-desc", "Off: image() cells that point to the web show a placeholder and nothing is requested. On: they load from the web after you confirm.", &[], "xtx(\"bases-set-net-desc\", \"Off: image() cells that point to the web show a placeholder and nothing is requested. On: they load from the web after you confirm.\")"),
            ("bases-set-net-forced", "Remote images stay blocked while Settings › Security › Load external resources is off.", &[], "xtx(\"bases-set-net-forced\", \"Remote images stay blocked while Settings › Security › Load external resources is off.\")"),
            ("bases-views-title", "Views", &[], "tx(\"bases-views-title\", \"Views\""),
            ("bases-configure-view", "Configure view", &[], "tx(\"bases-configure-view\", \"Configure view\""),
            ("bases-add-view", "Add view", &[], "tx(\"bases-add-view\", \"Add view\""),
            ("bases-duplicate-view", "Duplicate view", &[], "tx(\"bases-duplicate-view\", \"Duplicate view\""),
            ("bases-delete-view", "Delete view", &[], "tx(\"bases-delete-view\", \"Delete view\""),
            ("bases-view-name", "Name", &[], "tx(\"bases-view-name\", \"Name\""),
            ("bases-view-layout", "Layout", &[], "tx(\"bases-view-layout\", \"Layout\""),
            ("bases-layout-table", "Table", &[], "[\"table\", \"Table\"]"),
            ("bases-layout-cards", "Cards", &[], "[\"cards\", \"Cards\"]"),
            ("bases-layout-list", "List", &[], "[\"list\", \"List\"]"),
            ("bases-layout-kanban", "Kanban", &[], "[\"kanban\", \"Kanban\"]"),
            ("bases-cards-size", "Card size", &[], "tx(\"bases-cards-size\", \"Card size\""),
            ("bases-cards-image", "Image property", &[], "tx(\"bases-cards-image\", \"Image property\""),
            ("bases-cards-fit", "Image fit", &[], "tx(\"bases-cards-fit\", \"Image fit\""),
            ("bases-cards-ratio", "Image aspect ratio", &[], "tx(\"bases-cards-ratio\", \"Image aspect ratio\""),
            ("bases-fit-cover", "Cover", &[], "tx(\"bases-fit-cover\", \"Cover\""),
            ("bases-fit-contain", "Contain", &[], "tx(\"bases-fit-contain\", \"Contain\""),
            ("bases-list-markers", "Markers", &[], "tx(\"bases-list-markers\", \"Markers\""),
            ("bases-list-indent", "Indent properties", &[], "tx(\"bases-list-indent\", \"Indent properties\""),
            ("bases-list-separator", "Property separator", &[], "tx(\"bases-list-separator\", \"Property separator\""),
            ("bases-markers-none", "None", &[], "tx(\"bases-markers-none\", \"None\""),
            ("bases-markers-bullet", "Bullet", &[], "tx(\"bases-markers-bullet\", \"Bullet\""),
            ("bases-markers-number", "Number", &[], "tx(\"bases-markers-number\", \"Number\""),
            ("bases-limit-label", "Limit number of results", &[], "tx(\"bases-limit-label\", \"Limit number of results\""),
            ("bases-limit-placeholder", "e.g. 10", &[], "tx(\"bases-limit-placeholder\", \"e.g. 10\""),
            ("bases-show-all", "Show all", &[], "tx(\"bases-show-all\", \"Show all\""),
            ("bases-copy-clipboard", "Copy to clipboard", &[], "tx(\"bases-copy-clipboard\", \"Copy to clipboard\""),
            ("bases-export-csv", "Export CSV...", &[], "tx(\"bases-export-csv\", \"Export CSV...\""),
            ("bases-copy-error", "Could not copy: { $error }", &["error"], "tx(\"bases-copy-error\", \"Could not copy: \""),
            ("bases-export-error", "Could not export: { $error }", &["error"], "tx(\"bases-export-error\", \"Could not export: \""),
            ("bases-write-error", "This change could not be saved: { $error }", &["error"], "tx(\"bases-write-error\", \"This change could not be saved: \""),
            ("bases-sort-by", "Sort by", &[], "tx(\"bases-sort-by\", \"Sort by\""),
            ("bases-add-sort", "Add sort", &[], "tx(\"bases-add-sort\", \"Add sort\""),
            ("bases-dir-asc", "A → Z", &[], "tx(\"bases-dir-asc\", \"A → Z\""),
            ("bases-dir-desc", "Z → A", &[], "tx(\"bases-dir-desc\", \"Z → A\""),
            ("bases-remove", "Remove", &[], "tx(\"bases-remove\", \"Remove\""),
            ("bases-group-by", "Group by", &[], "tx(\"bases-group-by\", \"Group by\""),
            ("bases-group-manual", "Manual", &[], "tx(\"bases-group-manual\", \"Manual\""),
            ("bases-add-group", "Add group", &[], "tx(\"bases-add-group\", \"Add group\""),
            ("bases-add-group-placeholder", "Value", &[], "tx(\"bases-add-group-placeholder\", \"Value\""),
            ("bases-none", "None", &[], "tx(\"bases-none\", \"None\""),
            ("bases-hide-all", "Hide all", &[], "tx(\"bases-hide-all\", \"Hide all\""),
            ("bases-find-or-create", "Find or create...", &[], "tx(\"bases-find-or-create\", \"Find or create...\""),
            ("bases-add-formula", "Add formula", &[], "tx(\"bases-add-formula\", \"Add formula\""),
            ("bases-property-placeholder", "Property", &[], "tx(\"bases-property-placeholder\", \"Property\""),
            ("bases-search-placeholder", "Search...", &[], "tx(\"bases-search-placeholder\", \"Search...\""),
            ("bases-search-showing", "Showing { $count }", &["count"], "tx(\"bases-search-showing\", \"Showing \""),
            ("bases-filter-all-views", "All views", &[], "tx(\"bases-filter-all-views\", \"All views\""),
            ("bases-filter-this-view", "This view", &[], "tx(\"bases-filter-this-view\", \"This view\""),
            ("bases-filter-where", "where", &[], "tx(\"bases-filter-where\", \"where\""),
            ("bases-filter-and", "and", &[], "tx(\"bases-filter-and\", \"and\""),
            ("bases-filter-or", "or", &[], "tx(\"bases-filter-or\", \"or\""),
            ("bases-filter-conj-and", "All the following are true", &[], "[\"and\", \"All the following are true\"]"),
            ("bases-filter-conj-or", "Any of the following are true", &[], "[\"or\", \"Any of the following are true\"]"),
            ("bases-filter-conj-not", "None of the following are true", &[], "[\"not\", \"None of the following are true\"]"),
            ("bases-filter-operator", "Operator", &[], "tx(\"bases-filter-operator\", \"Operator\""),
            ("bases-filter-empty", "Empty", &[], "tx(\"bases-filter-empty\", \"Empty\""),
            ("bases-filter-advanced", "Advanced filter", &[], "tx(\"bases-filter-advanced\", \"Advanced filter\""),
            ("bases-filter-remove", "Remove filter", &[], "tx(\"bases-filter-remove\", \"Remove filter\""),
            ("bases-filter-remove-group", "Remove filter group", &[], "tx(\"bases-filter-remove-group\", \"Remove filter group\""),
            ("bases-add-filter", "Add filter", &[], "tx(\"bases-add-filter\", \"Add filter\""),
            ("bases-add-filter-group", "Add filter group", &[], "tx(\"bases-add-filter-group\", \"Add filter group\""),
            ("bases-filter-op-is", "is", &[], "=> \"is\""),
            ("bases-filter-op-is-not", "is not", &[], "=> \"is not\""),
            ("bases-filter-op-starts-with", "starts with", &[], "=> \"starts with\""),
            ("bases-filter-op-ends-with", "ends with", &[], "=> \"ends with\""),
            ("bases-filter-op-is-empty", "is empty", &[], "=> \"is empty\""),
            ("bases-filter-op-contains", "contains", &[], "=> \"contains\""),
            ("bases-filter-op-contains-any", "contains any of", &[], "=> \"contains any of\""),
            ("bases-filter-op-contains-all", "contains all of", &[], "=> \"contains all of\""),
            ("bases-filter-op-not-starts-with", "does not start with", &[], "=> \"does not start with\""),
            ("bases-filter-op-not-ends-with", "does not end with", &[], "=> \"does not end with\""),
            ("bases-filter-op-is-not-empty", "is not empty", &[], "=> \"is not empty\""),
            ("bases-filter-op-not-contains", "does not contain", &[], "=> \"does not contain\""),
            ("bases-filter-op-not-contains-any", "does not contain any of", &[], "=> \"does not contain any of\""),
            ("bases-filter-op-not-contains-all", "does not contain all of", &[], "=> \"does not contain all of\""),
            ("bases-filter-op-eq", "=", &[], "=> \"=\""),
            ("bases-filter-op-ne", "≠", &[], "=> \"≠\""),
            ("bases-filter-op-lt", "<", &[], "=> \"<\""),
            ("bases-filter-op-le", "≤", &[], "=> \"≤\""),
            ("bases-filter-op-gt", ">", &[], "=> \">\""),
            ("bases-filter-op-ge", "≥", &[], "=> \"≥\""),
            ("bases-filter-op-on", "on", &[], "=> \"on\""),
            ("bases-filter-op-not-on", "not on", &[], "=> \"not on\""),
            ("bases-filter-op-before", "before", &[], "=> \"before\""),
            ("bases-filter-op-on-or-before", "on or before", &[], "=> \"on or before\""),
            ("bases-filter-op-after", "after", &[], "=> \"after\""),
            ("bases-filter-op-on-or-after", "on or after", &[], "=> \"on or after\""),
            ("bases-filter-op-is-exactly", "is exactly", &[], "=> \"is exactly\""),
            ("bases-filter-op-is-not-exactly", "is not exactly", &[], "=> \"is not exactly\""),
            ("bases-filter-op-links-to", "links to", &[], "=> \"links to\""),
            ("bases-filter-op-in-folder", "in folder", &[], "=> \"in folder\""),
            ("bases-filter-op-has-tag", "has tag", &[], "=> \"has tag\""),
            ("bases-filter-op-has-property", "has property", &[], "=> \"has property\""),
            ("bases-filter-op-not-links-to", "does not link to", &[], "=> \"does not link to\""),
            ("bases-filter-op-not-in-folder", "is not in folder", &[], "=> \"is not in folder\""),
            ("bases-filter-op-not-has-tag", "does not have tag", &[], "=> \"does not have tag\""),
            ("bases-filter-op-not-has-property", "does not have property", &[], "=> \"does not have property\""),
            ("bases-formula", "Formula", &[], "tx(\"bases-formula\", \"Formula\""),
            ("bases-formula-valid", "Valid formula", &[], "tx(\"bases-formula-valid\", \"Valid formula\""),
            ("bases-formula-invalid", "Invalid formula: { $error }", &["error"], "tx(\"bases-formula-invalid\", \"Invalid formula: \""),
            ("bases-edit-property", "Edit property", &[], "tx(\"bases-edit-property\", \"Edit property\""),
            ("bases-display-name", "Display name", &[], "tx(\"bases-display-name\", \"Display name\""),
            ("bases-property-type", "Property type", &[], "tx(\"bases-property-type\", \"Property type\""),
            ("bases-ptype-checkbox", "Checkbox", &[], "[\"checkbox\", \"Checkbox\"]"),
            ("bases-ptype-date", "Date", &[], "[\"date\", \"Date\"]"),
            ("bases-ptype-datetime", "Date & time", &[], "[\"datetime\", \"Date & time\"]"),
            ("bases-ptype-multitext", "List", &[], "[\"multitext\", \"List\"]"),
            ("bases-ptype-number", "Number", &[], "[\"number\", \"Number\"]"),
            ("bases-ptype-text", "Text", &[], "[\"text\", \"Text\"]"),
            ("bases-hdr-hide", "Hide column", &[], "tx(\"bases-hdr-hide\", \"Hide column\""),
            ("bases-hdr-summarize", "Summarize...", &[], "tx(\"bases-hdr-summarize\", \"Summarize...\""),
            ("bases-hdr-group", "Group by this property", &[], "tx(\"bases-hdr-group\", \"Group by this property\""),
            ("bases-hdr-sort-asc", "Sort A → Z", &[], "tx(\"bases-hdr-sort-asc\", \"Sort A → Z\""),
            ("bases-hdr-sort-desc", "Sort Z → A", &[], "tx(\"bases-hdr-sort-desc\", \"Sort Z → A\""),
            ("bases-hdr-edit", "Edit property...", &[], "tx(\"bases-hdr-edit\", \"Edit property...\""),
            ("bases-hdr-edit-title", "Edit { $name }", &["name"], "tx(\"bases-hdr-edit-title\", \"Edit \""),
            ("bases-hdr-type", "Property type", &[], "tx(\"bases-hdr-type\", \"Property type\""),
            ("bases-summary-average", "Average", &[], "\"Average\""),
            ("bases-summary-empty", "Empty", &[], "\"Empty\""),
            ("bases-summary-filled", "Filled", &[], "\"Filled\""),
            ("bases-summary-max", "Max", &[], "\"Max\""),
            ("bases-summary-median", "Median", &[], "\"Median\""),
            ("bases-summary-min", "Min", &[], "\"Min\""),
            ("bases-summary-range", "Range", &[], "\"Range\""),
            ("bases-summary-stddev", "Stddev", &[], "\"Stddev\""),
            ("bases-summary-sum", "Sum", &[], "\"Sum\""),
            ("bases-summary-unique", "Unique", &[], "\"Unique\""),
            ("bases-summary-checked", "Checked", &[], "\"Checked\""),
            ("bases-summary-unchecked", "Unchecked", &[], "\"Unchecked\""),
            ("bases-summary-earliest", "Earliest", &[], "\"Earliest\""),
            ("bases-summary-latest", "Latest", &[], "\"Latest\""),
            ("bases-summary-add", "Add summary", &[], "tx(\"bases-summary-add\", \"Add summary\""),
            ("bases-new-note", "New note", &[], "tx(\"bases-new-note\", \"New note\""),
            ("bases-new-in", "In: { $folder }", &["folder"], "tx(\"bases-new-in\", \"In: \""),
            ("bases-new-create", "Create", &[], "tx(\"bases-new-create\", \"Create\""),
            // P4: the cell editors (ui/plugins/bases-cells.js)
            ("bases-cell-ro", "Read-only: { $text }", &["text"], "tx(\"bases-cell-ro\", \"Read-only: { $text }\""),
            ("bases-cell-err-number", "Not a number", &[], "[\"bases-cell-err-number\", \"Not a number\"]"),
            ("bases-cell-err-date", "Not a date (YYYY-MM-DD)", &[], "[\"bases-cell-err-date\", \"Not a date (YYYY-MM-DD)\"]"),
            ("bases-cell-err-datetime", "Not a date or date and time (YYYY-MM-DD or YYYY-MM-DDTHH:MM)", &[], "[\"bases-cell-err-datetime\", \"Not a date or date and time (YYYY-MM-DD or YYYY-MM-DDTHH:MM)\"]"),
            ("bases-cell-err-year", "Years before 1000 are not written", &[], "[\"bases-cell-err-year\", \"Years before 1000 are not written\"]"),
            ("bases-cell-err-tag-space", "A tag cannot contain spaces", &[], "[\"bases-cell-err-tag-space\", \"A tag cannot contain spaces\"]"),
            ("bases-cell-err-name", "Not a valid file name", &[], "[\"bases-cell-err-name\", \"Not a valid file name\"]"),
            ("bases-cell-err-write", "This value cannot be written here; the note was not changed", &[], "[\"bases-cell-err-write\", \"This value cannot be written here; the note was not changed\"]"),
            ("bases-cell-undo-changed", "The note changed after that edit; nothing was undone", &[], "tx(\"bases-cell-undo-changed\", \"The note changed after that edit; nothing was undone\""),
            ("bases-cell-conflict-title", "The note changed", &[], "tx(\"bases-cell-conflict-title\", \"The note changed\""),
            ("bases-cell-conflict", "This note changed on disk while you were editing the cell.", &[], "tx(\"bases-cell-conflict\", \"This note changed on disk while you were editing the cell.\""),
            ("bases-cell-keep-mine", "Keep mine", &[], "tx(\"bases-cell-keep-mine\", \"Keep mine\""),
            ("bases-cell-take-theirs", "Take theirs", &[], "tx(\"bases-cell-take-theirs\", \"Take theirs\""),
            ("bases-cell-empty", "Empty", &[], "tx(\"bases-cell-empty\", \"Empty\""),
            // P5: embeds (ui/plugins/bases.js, BASES-UI-33)
            ("bases-edit-block", "Edit this block", &[], "tx(\"bases-edit-block\", \"Edit this block\""),
            // P5a: the Kanban board (ui/plugins/bases-kanban.js, bases.js)
            ("bases-kanban-create", "Create new note", &[], "tx(\"bases-kanban-create\", \"Create new note\""),
            ("bases-kanban-new", "New", &[], "tx(\"bases-kanban-new\", \"New\""),
            ("bases-kanban-add-columns", "Add columns", &[], "tx(\"bases-kanban-add-columns\", \"Add columns\""),
            ("bases-kanban-add-columns-text", "Choose a property to group by.", &[], "tx(\"bases-kanban-add-columns-text\", \"Choose a property to group by.\""),
            ("bases-kanban-choose-property", "Choose property", &[], "tx(\"bases-kanban-choose-property\", \"Choose property\""),
            ("bases-kanban-no-columns", "No columns", &[], "tx(\"bases-kanban-no-columns\", \"No columns\""),
            ("bases-kanban-no-columns-text", "Select groups to show as columns.", &[], "tx(\"bases-kanban-no-columns-text\", \"Select groups to show as columns.\""),
            ("bases-kanban-edit-groups", "Edit groups...", &[], "tx(\"bases-kanban-edit-groups\", \"Edit groups...\""),
            ("bases-kanban-more", "{ $count } more", &["count"], "tx(\"bases-kanban-more\", c.more + \" more\", { count: String(c.more) })"),
            ("bases-kanban-blank", "(empty)", &[], "tx(\"bases-kanban-blank\", \"(empty)\""),
            ("bases-kanban-lifted", "Picked up { $name }. Left and Right choose a column, Enter drops, Escape cancels.", &["name"], "tx(\"bases-kanban-lifted\", \"Picked up \" + stem(path) + \". Left and Right choose a column, Enter drops, Escape cancels.\", { name: stem(path) })"),
            ("bases-kanban-lift-cancel", "Move cancelled", &[], "tx(\"bases-kanban-lift-cancel\", \"Move cancelled\""),
            ("bases-kanban-move-title", "Move note", &[], "tx(\"bases-kanban-move-title\", \"Move note\""),
            ("bases-kanban-move-text", "Move \"{ $name }\" to \"{ $folder }\"?", &["name", "folder"], "tx(\"bases-kanban-move-text\", \"Move \\\"\" + name + \"\\\" to \\\"\" + folder + \"\\\"?\", { name, folder })"),
            ("bases-kanban-move", "Move", &[], "tx(\"bases-kanban-move\", \"Move\""),
            ("bases-kanban-cancel", "Cancel", &[], "tx(\"bases-kanban-cancel\", \"Cancel\""),
            ("bases-kanban-derived", "These columns come from a computed property; moving a card changes nothing.", &[], "tx(\"bases-kanban-derived\", \"These columns come from a computed property; moving a card changes nothing.\""),
            ("bases-kanban-not-note", "Only notes can be moved between columns.", &[], "tx(\"bases-kanban-not-note\", \"Only notes can be moved between columns.\""),
        ];
        let en_src = ftl("en").unwrap();
        let en_keys = keys(en_src).unwrap();
        let ours: Vec<&String> = en_keys.iter().filter(|k| k.starts_with("bases-") || k.starts_with("cmd-bases-")).collect();
        assert_eq!(ours.len(), rows.len(), "every bases-* message is pinned here: {ours:?}");
        for (id, want, args, lit) in rows {
            let line = en_src.lines().find(|l| l.starts_with(&format!("{id} = "))).unwrap_or_else(|| panic!("en: no {id}"));
            assert_eq!(&line[id.len() + 3..], *want, "en {id}");
            assert!(srcs.contains(lit), "{id}: the fallback literal {lit:?} is not in the UI source");
            let fa: Vec<(&str, &str)> = args.iter().map(|a| (*a, "ARG-P2")).collect();
            let en_s = format_in("en", id, &fa).unwrap_or_else(|| panic!("en {id} does not format"));
            for (code, _, src) in LANGS {
                let l = src.lines().find(|l| l.starts_with(&format!("{id} = "))).unwrap_or_else(|| panic!("{code}: no {id}"));
                for a in *args {
                    assert_eq!(l.matches(&format!("{{ ${a} }}")).count(), 1, "{code} {id}: placeable {a} must appear once: {l}");
                }
                assert_eq!(l.matches("{ $").count(), args.len(), "{code} {id}: unknown placeable: {l}");
                let s = format_in(code, id, &fa).unwrap_or_else(|| panic!("{code}: {id} does not format"));
                assert!(!s.trim().is_empty(), "{code} {id} is empty");
                // the comparison operators are symbols in every language (bases-filter-op-eq … -ge);
                // BASES_SAME_AS_EN: words a language really writes like English (loanwords, cognates)
                let symbol = matches!(*id, "bases-filter-op-eq" | "bases-filter-op-ne" | "bases-filter-op-lt" | "bases-filter-op-le" | "bases-filter-op-gt" | "bases-filter-op-ge");
                if *code != "en" && !symbol && !BASES_SAME_AS_EN.contains(&(*code, *id)) && !matches!(*id, "bases-results" | "bases-err-at") {
                    assert_ne!(s, en_s, "{code} {id}: untranslated");
                }
            }
        }
        // the toolbar and placeholder ids are built as "bases-tb-" + kind / "bases-img-blocked-" + why
        assert!(srcs.contains("tx(\"bases-tb-\" + k, en)") && srcs.contains("o.tx(\"bases-img-blocked-\" + why,"));
        // the Bases core row's description goes through bases-core-desc
        assert!(srcs.contains("I18N.tk(\"bases-core-desc\", CORE_DESC[id][1])"));
        // P3 ids built from a key: layouts, conjunctions, property types, filter operators, summaries
        for lit in ["tx(\"bases-layout-\" + k, en)", "tx(\"bases-filter-conj-\" + k, en)", "tx(\"bases-ptype-\" + k, en)",
            "tx(\"bases-filter-op-\" + o.key, o.label)", "tx(\"bases-summary-\" + e.name.toLowerCase(), e.name)"] {
            assert!(srcs.contains(lit), "{lit} is not in the UI source");
        }
        // every operator of every type has its message, with the engine's English label
        use opensidian_lib::bases::filterui::{ops, PType};
        for t in [PType::Text, PType::Number, PType::Date, PType::Datetime, PType::List, PType::Checkbox, PType::File] {
            for o in ops(t) {
                let id = format!("bases-filter-op-{}", o.key());
                assert_eq!(format_in("en", &id, &[]).as_deref(), Some(o.label()), "{id}");
            }
        }
    }
}
