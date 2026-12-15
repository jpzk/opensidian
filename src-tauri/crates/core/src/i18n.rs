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
    ("fr", "Français", include_str!("../../../../locales/fr/main.ftl")),
    ("it", "Italiano", include_str!("../../../../locales/it/main.ftl")),
    ("de", "Deutsch", include_str!("../../../../locales/de/main.ftl")),
    ("tr", "Türkçe", include_str!("../../../../locales/tr/main.ftl")),
    ("vi", "Tiếng Việt", include_str!("../../../../locales/vi/main.ftl")),
    ("th", "ไทย", include_str!("../../../../locales/th/main.ftl")),
    ("id", "Bahasa Indonesia", include_str!("../../../../locales/id/main.ftl")),
    ("hi", "हिन्दी", include_str!("../../../../locales/hi/main.ftl")),
    ("pt-BR", "Português (Brasil)", include_str!("../../../../locales/pt-BR/main.ftl")),
    ("ar", "العربية", include_str!("../../../../locales/ar/main.ftl")),
    ("fa", "فارسی", include_str!("../../../../locales/fa/main.ftl")),
    ("he", "עברית", include_str!("../../../../locales/he/main.ftl")),
    ("ur", "اردو", include_str!("../../../../locales/ur/main.ftl")),
];

/// the UI languages written right to left: their page gets <html dir="rtl"> (desktop main.rs
/// i18n_init_js before the first paint, web tauri-shim.js from i18n_boot's "rtl", ui/i18n.js on a
/// live switch). Every other language keeps the page as it was (no dir attribute).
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
        assert!(ftl("de").is_some_and(|s| !s.is_empty()) && ftl("nl").is_none() && ftl("pt").is_none());
        assert_eq!(LANGS.len(), 19, "the 19 UI languages of develop #531 / #542");
        assert!(valid_setting(AUTO) && valid_setting("ja") && !valid_setting("xx"));
        assert_eq!(resolve_with("ko", || unreachable!()), "ko");
        assert_eq!(resolve_with("xx", || unreachable!()), "en");
        assert_eq!(resolve_with(AUTO, || "ru"), "ru");
    }

    #[test]
    fn tags_and_slugs() {
        assert_eq!(match_tag("ja_JP.UTF-8"), Some("ja"));
        assert_eq!(match_tag("zh-Hant-TW"), Some("zh-CN"));
        assert_eq!(match_tag("de-DE"), Some("de"));
        assert_eq!(match_tag("nl-NL"), None);
        assert_eq!((match_tag("in_ID"), match_tag("iw_IL"), match_tag("pt-PT"), match_tag("ar-EG")), (Some("id"), Some("he"), Some("pt-BR"), Some("ar")));
        assert_eq!(system_lang_from(|k| (k == "LANG").then(|| "es_ES".to_string())), "es");
        assert_eq!(system_lang_from(|_| None), "en");
        assert_eq!(slug("Open settings..."), "open-settings-dots");
    }

    /// develop #542: exactly ar fa he ur are right to left, every RTL code is a shipped language,
    /// every other language stays LTR (shared by the desktop init script and the web i18n_boot)
    #[test]
    fn rtl_set_is_the_four_shipped_rtl_languages() {
        assert_eq!(RTL, &["ar", "fa", "he", "ur"]);
        for c in RTL {
            assert!(ftl(c).is_some_and(|s| !s.is_empty()), "{c} is not a shipped language");
        }
        for (c, _, _) in LANGS.iter().filter(|l| !RTL.contains(&l.0)) {
            assert!(!is_rtl(c), "{c} must stay LTR");
        }
        assert!(!is_rtl("auto") && !is_rtl("AR") && !is_rtl(""));
    }
}
