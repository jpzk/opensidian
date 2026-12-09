// SPDX-License-Identifier: GPL-3.0-or-later
//! #220 UI translations: the pure half, moved here from the desktop i18n.rs
//! (goal wasm item 5) so the web build hands the UI the SAME embedded .ftl
//! tables and resolves the Language setting the same way. locales/<lang>/main.ftl
//! at the repo root is embedded (include_str!); ui/i18n.js formats it. The
//! desktop keeps the fluent-bundle formatting (native dialogs), the translator
//! preview (OPENSIDIAN_LOCALES_DIR, a file read) and the POSIX env lookup.

/// (code, native name, ftl source) in the order the Language list shows them.
/// The native names are what each speaker calls the language; they are never
/// translated (a Japanese UI still lists "Español").
pub const LANGS: &[(&str, &str, &str)] = &[
    ("en", "English", include_str!("../../../../locales/en/main.ftl")),
    ("zh-CN", "中文", include_str!("../../../../locales/zh-CN/main.ftl")),
    ("ko", "한국어", include_str!("../../../../locales/ko/main.ftl")),
    ("ru", "Русский", include_str!("../../../../locales/ru/main.ftl")),
    ("es", "Español", include_str!("../../../../locales/es/main.ftl")),
    ("ja", "日本語", include_str!("../../../../locales/ja/main.ftl")),
];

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

/// the language a setting value resolves to; `system` is asked only for
/// "auto" (desktop: POSIX env, web: navigator.language via match_tag)
pub fn resolve_with(setting: &str, system: impl FnOnce() -> &'static str) -> &'static str {
    if setting == AUTO {
        return system();
    }
    LANGS.iter().find(|l| l.0 == setting).map(|l| l.0).unwrap_or("en")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_and_settings() {
        assert_eq!(LANGS[0].0, "en");
        assert!(ftl("en").is_some_and(|s| !s.is_empty()));
        assert!(ftl("de").is_none());
        assert!(valid_setting(AUTO) && valid_setting("ja") && !valid_setting("xx"));
        assert_eq!(resolve_with("ko", || unreachable!()), "ko");
        assert_eq!(resolve_with("xx", || unreachable!()), "en");
        assert_eq!(resolve_with(AUTO, || "ru"), "ru");
    }

    #[test]
    fn tags_and_slugs() {
        assert_eq!(match_tag("ja_JP.UTF-8"), Some("ja"));
        assert_eq!(match_tag("zh-Hant-TW"), Some("zh-CN"));
        assert_eq!(match_tag("de-DE"), None);
        assert_eq!(system_lang_from(|k| (k == "LANG").then(|| "es_ES".to_string())), "es");
        assert_eq!(system_lang_from(|_| None), "en");
        assert_eq!(slug("Open settings..."), "open-settings-dots");
    }
}
