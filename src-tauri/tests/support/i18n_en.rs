// SPDX-License-Identifier: GPL-3.0-or-later
//! `I18N` for tests that run a piece of the UI in JavaScriptCore without ui/i18n.js: the English texts come
//! from the shipped locales/en/main.ftl, so a test asserts the words a user reads, never a copy of them.
//! `lgName` / `whySoon` are the two ui/main.js helpers other files call; they are taken from its source.
use javascriptcore::{ContextExt, ExceptionExt, ValueExt};

pub fn load(ctx: &javascriptcore::Context) {
    // a plural choice stands on several lines in the file; joined: `{ $n -> [one] note *[other] notes }`
    let ftl = include_str!("../../../locales/en/main.ftl").replace("\n    [", " [").replace("\n   *[", " *[").replace("\n  }", " }");
    let en: serde_json::Map<String, serde_json::Value> = ftl
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once(" = "))
        .map(|(k, v)| (k.to_string(), v.into()))
        .collect();
    ctx.evaluate(&format!(
        r#"var I18N = (function (M) {{
  function t(id, a) {{ return M[id] == null ? id : M[id].replace(/\{{ \$([a-z]+) -> \[one\] (.*?) \*\[other\] (.*?) \}}/g, function (_, k, one, other) {{ return a[k] === 1 ? one : other; }}).replace(/\{{ \$([a-z]+) \}}/g, function (_, k) {{ return String(a[k]); }}); }}
  return {{ t: t, m: function (s) {{ return s; }}, tk: function (id, en, a) {{ return M[id] == null ? en : t(id, a); }},
            err: function (e) {{ return String((e && e.message) || e); }},
            lang: function () {{ return "en"; }}, dir: function () {{ return "ltr"; }}, apply: function () {{}}, onChange: function () {{}} }};
}})({});"#,
        serde_json::Value::Object(en)
    ));
    let main = include_str!("../../../ui/main.js");
    let line = |head: &str| main.lines().find(|l| l.starts_with(head)).unwrap_or_else(|| panic!("{head} not in ui/main.js"));
    ctx.evaluate(&line("const lgName = ").replacen("const ", "var ", 1));
    ctx.evaluate(line("function whySoon("));
    if let Some(e) = ctx.exception() {
        panic!("i18n_en: {}", e.to_str());
    }
}
