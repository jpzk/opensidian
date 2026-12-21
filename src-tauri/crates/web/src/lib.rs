// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* opensidian_web — wasm-bindgen entry points for the browser build. The UI's
   window.__TAURI__.core.invoke(cmd, args) is routed here by web/tauri-shim.js.
   This crate only adapts JS <-> opensidian_core; logic belongs in core.
   - backend.rs: the command router (plain Rust, unit-tested on a MemVault)
   - table.rs:   the desktop-only command classes of docs/web/commands.md
   - filehist.rs: File recovery snapshots in the app store (outside the vault)
   - opfs.rs:    the Vault trait on OPFS (wasm32 only)
   JS API (wasm-bindgen --target web):
     await init("vault")                 open OPFS:/vault, build the index
     await import_zip(u8, replace) / import_files(paths, datas, replace)
       -> report JSON; await export_zip() -> Uint8Array (vault import/export)
     unsupported_cmds() -> JSON array of the desktop-only commands (the UI hides them)
     drop_cap(name) -> byte cap (0 = refused) / drop_stage(names, sizes, dirs, datas)
       -> one-shot ticket for attach_files / drop_into (web-drop, crate::drop)
     await dispatch(cmd, JSON.stringify(args))   resolves with the command's
       value, rejects with its error string (like a tauri command Result) */
#![deny(unused_must_use)]

pub mod backend;
pub mod bases;
pub mod canvas;
pub mod drop;
pub mod embeds;
pub mod filehist;
pub mod table;
#[cfg(debug_assertions)]
pub mod selftest;
#[cfg(target_arch = "wasm32")]
mod opfs;

use wasm_bindgen::prelude::*;

/// Backend version (opensidian_core::VERSION), for the shim's boot log.
#[wasm_bindgen]
pub fn core_version() -> String {
    opensidian_core::VERSION.to_string()
}

/// table::UNSUPPORTED as a JSON array: the shim's __OS_WEB.unsupported(cmd), which
/// the UI asks to hide or disable a desktop-only feature (docs/web/commands.md).
#[wasm_bindgen]
pub fn unsupported_cmds() -> String {
    serde_json::to_string(table::UNSUPPORTED).unwrap_or_else(|_| "[]".into())
}

/// web-drop: what one drop may stage in memory in total (core drop::MAX_STAGED_BYTES); the
/// shim stops reading bytes past it and those files are refused with the limit
#[wasm_bindgen]
pub fn drop_budget() -> f64 {
    opensidian_core::drop::MAX_STAGED_BYTES as f64
}

/// web-drop: the byte cap for a dropped file name (core drop::cap_for): 0 = refused by
/// name or type before anything is read. The shim reads a file's bytes only when
/// 0 < size <= cap, so a 2 GB file is never pulled into memory.
#[wasm_bindgen]
pub fn drop_cap(name: &str) -> f64 {
    opensidian_core::drop::cap_for(name) as f64
}

/// The page's i18n boot data (window.__OS_I18N, ui/i18n.js), as the desktop's
/// i18n_init_js builds it: `setting` = the stored Language value, `langs_json` =
/// navigator.languages; the system language is the first tag core maps.
#[wasm_bindgen]
pub fn i18n_boot(setting: &str, langs_json: &str) -> String {
    use opensidian_core::i18n;
    let tags: Vec<String> = serde_json::from_str(langs_json).unwrap_or_default();
    let system = tags.iter().find_map(|t| i18n::match_tag(t)).unwrap_or("en");
    let setting = if i18n::valid_setting(setting) { setting } else { i18n::AUTO };
    let lang = i18n::resolve_with(setting, || system);
    serde_json::json!({
        "setting": setting,
        "system": system,
        "lang": lang,
        "langs": i18n::LANGS.iter().map(|l| [l.0, l.1]).collect::<Vec<_>>(),
        "en": i18n::ftl("en"),
        "ftl": i18n::ftl(lang),
        // develop #542: the right-to-left set (ui/i18n.js sets / clears <html dir> from it; the shim sets it
        // before the first ui script, as the desktop init script does)
        "rtl": i18n::RTL,
        "dir": if i18n::is_rtl(lang) { "rtl" } else { "ltr" },
    })
    .to_string()
}

#[cfg(target_arch = "wasm32")]
mod js {
    use std::cell::RefCell;
    use std::rc::Rc;

    use js_sys::Promise;
    use wasm_bindgen::prelude::*;
    use wasm_bindgen_futures::future_to_promise;

    use crate::backend::Backend;
    use crate::opfs::OpfsVault;

    thread_local! {
        static BACKEND: RefCell<Option<Rc<Backend>>> = const { RefCell::new(None) };
    }

    fn backend() -> Option<Rc<Backend>> {
        BACKEND.with(|b| b.borrow().clone())
    }

    /// Open OPFS:/<dir> (default "vault") as the vault and index it. A second
    /// call is a no-op: one page = one vault, as one desktop window = one vault.
    #[wasm_bindgen]
    pub fn init(dir: Option<String>) -> Promise {
        future_to_promise(async move {
            if backend().is_none() {
                let dir = dir.unwrap_or_else(|| "vault".into());
                let v = OpfsVault::open(&dir).await.map_err(|e| JsValue::from_str(&e.to_string()))?;
                // bookmark ctimes / history stamps: std's clock panics on wasm32
                opensidian_core::clock::set_clock(|| js_sys::Date::now() as u64);
                let mut b = Backend::open(Box::new(v), &format!("/opfs/{dir}")).await;
                // machine-scoped settings live beside the vault, not in it (an
                // exported zip carries the vault's .obsidian, not this browser's theme)
                let app = OpfsVault::open("app").await.map_err(|e| JsValue::from_str(&e.to_string()))?;
                b.set_cfg_store(Box::new(app)).await;
                BACKEND.with(|s| *s.borrow_mut() = Some(Rc::new(b)));
            }
            Ok(JsValue::UNDEFINED)
        })
    }

    /// Re-walk the vault after files were replaced behind the index (import).
    #[wasm_bindgen]
    pub fn reindex() -> Promise {
        future_to_promise(async move {
            let b = backend().ok_or_else(|| JsValue::from_str("backend not initialised"))?;
            b.reindex().await;
            Ok(JsValue::UNDEFINED)
        })
    }

    /// The notes this page wrote since the last call, as the desktop watcher's
    /// `vault-changed` payload JSON, or undefined. The shim broadcasts it to the
    /// other tabs (same OPFS vault): the web replacement for the fs watcher.
    #[wasm_bindgen]
    pub fn take_change() -> Option<String> {
        backend().and_then(|b| b.take_change()).map(|c| c.to_json().to_string())
    }

    fn js_err(e: impl std::fmt::Display) -> JsValue {
        JsValue::from_str(&e.to_string())
    }

    /// Import a .zip (bytes). Resolves with the report JSON
    /// {written, dirs, skipped: [[path, reason]], change}; the shim hands
    /// `change` to window.__OS_WEB.externalChange (this page + other tabs).
    #[wasm_bindgen]
    pub fn import_zip(zip: js_sys::Uint8Array, replace: bool) -> Promise {
        let bytes = zip.to_vec();
        future_to_promise(async move {
            let b = backend().ok_or_else(|| js_err("backend not initialised"))?;
            let r = b.import_zip(&bytes, replace).await.map_err(js_err)?;
            Ok(JsValue::from_str(&r.to_string()))
        })
    }

    /// Import picked / dropped files: `paths[i]` (webkitRelativePath or the
    /// entry's fullPath) with `datas[i]` = Uint8Array, or null for a folder.
    #[wasm_bindgen]
    pub fn import_files(paths: js_sys::Array, datas: js_sys::Array, replace: bool) -> Promise {
        let mut items = Vec::with_capacity(paths.length() as usize);
        for i in 0..paths.length() {
            let p = paths.get(i).as_string().unwrap_or_default();
            let d = datas.get(i);
            items.push(if d.is_null() || d.is_undefined() {
                opensidian_core::vaultzip::Item::dir(p)
            } else {
                opensidian_core::vaultzip::Item::file(p, js_sys::Uint8Array::new(&d).to_vec())
            });
        }
        future_to_promise(async move {
            let b = backend().ok_or_else(|| js_err("backend not initialised"))?;
            let r = b.import_items(items, replace).await.map_err(js_err)?;
            Ok(JsValue::from_str(&r.to_string()))
        })
    }


    /// web-drop: stage one OS drop -> its one-shot ticket (crate::drop). `names[i]`,
    /// `sizes[i]` (File.size), `dirs[i]` (a folder entry), `datas[i]` = Uint8Array or
    /// null (not read: a folder, or refused by drop_cap). attach_files / drop_into
    /// consume the ticket; every rule is applied there, not here.
    #[wasm_bindgen]
    pub fn drop_stage(names: js_sys::Array, sizes: js_sys::Array, dirs: js_sys::Array, datas: js_sys::Array) -> Result<String, JsValue> {
        let b = backend().ok_or_else(|| js_err("backend not initialised"))?;
        let mut items = Vec::with_capacity(names.length() as usize);
        for i in 0..names.length() {
            let d = datas.get(i);
            items.push(crate::drop::Item {
                name: names.get(i).as_string().unwrap_or_default(),
                size: sizes.get(i).as_f64().filter(|n| n.is_finite() && *n >= 0.0).unwrap_or(0.0) as u64,
                dir: dirs.get(i).as_bool().unwrap_or(false),
                data: if d.is_null() || d.is_undefined() { None } else { Some(js_sys::Uint8Array::new(&d).to_vec()) },
                over: None,
            });
        }
        b.drop_stage(items).map_err(js_err)
    }
    /// The whole vault as a .zip: resolves with a Uint8Array.
    #[wasm_bindgen]
    pub fn export_zip() -> Promise {
        future_to_promise(async move {
            let b = backend().ok_or_else(|| js_err("backend not initialised"))?;
            let z = b.export_zip().await.map_err(js_err)?;
            Ok(js_sys::Uint8Array::from(&z[..]).into())
        })
    }

    /// A vault image for an `<img data-web-media>` (reading view, WebEmbeds) or an editor
    /// `opensidian-img://localhost/<pct path>` src: resolves with [mime, Uint8Array] or null.
    /// The rules are core::imgserve (the desktop opensidian-img: handler's decode, containment,
    /// type allowlist and cap); the MIME is from that table, never from the file. Not a tauri
    /// command (the desktop serves these on its scheme), so the inventory is unchanged.
    #[wasm_bindgen]
    pub fn image_bytes(target: String) -> Promise {
        future_to_promise(async move {
            let b = backend().ok_or_else(|| js_err("backend not initialised"))?;
            Ok(match opensidian_core::imgserve::image_bytes_v(b.vault(), &target).await {
                Some((mime, body)) => {
                    let a = js_sys::Array::new();
                    a.push(&JsValue::from_str(mime));
                    a.push(&js_sys::Uint8Array::from(&body[..]));
                    a.into()
                }
                None => JsValue::NULL,
            })
        })
    }

    #[wasm_bindgen]
    pub fn dispatch(cmd: String, args_json: Option<String>) -> Promise {
        future_to_promise(async move {
            let b = backend().ok_or_else(|| JsValue::from_str("backend not initialised"))?;
            let args: serde_json::Value = match args_json.as_deref().map(str::trim) {
                None | Some("") => serde_json::Value::Object(Default::default()),
                Some(s) => serde_json::from_str(s).map_err(|e| JsValue::from_str(&format!("bad args for {cmd}: {e}")))?,
            };
            match b.call(&cmd, &args).await {
                Ok(v) => {
                    let s = serde_json::to_string(&v).map_err(|e| JsValue::from_str(&e.to_string()))?;
                    js_sys::JSON::parse(&s)
                }
                Err(e) => Err(JsValue::from_str(&e)),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn i18n_boot_resolves_setting_and_navigator_languages() {
        // the first navigator tag core maps decides ("nl" ships no table; "fr" did not before #531)
        let v: serde_json::Value = serde_json::from_str(&i18n_boot("auto", r#"["nl-NL","ja-JP"]"#)).unwrap();
        assert_eq!(v["system"], "ja");
        assert_eq!(v["lang"], "ja");
        assert!(v["ftl"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(v["en"].as_str().is_some_and(|s| !s.is_empty()));
        let v: serde_json::Value = serde_json::from_str(&i18n_boot("es", "[]")).unwrap();
        assert_eq!((v["setting"].as_str(), v["system"].as_str(), v["lang"].as_str()), (Some("es"), Some("en"), Some("es")));
        let v: serde_json::Value = serde_json::from_str(&i18n_boot("xx", "not json")).unwrap();
        assert_eq!((v["setting"].as_str(), v["lang"].as_str()), (Some("auto"), Some("en")));
        assert_eq!(v["langs"].as_array().map(Vec::len), Some(opensidian_core::i18n::LANGS.len()));
        assert_eq!(v["langs"].as_array().map(Vec::len), Some(19), "all 19 UI languages on web");
        assert_eq!(v["dir"], "ltr");
    }
    /// develop #531 / #542 on web: German and Arabic load from the same embedded tables, Arabic is
    /// laid out right to left (dir + the RTL set ui/i18n.js keys on), German is not
    #[test]
    fn i18n_boot_carries_rtl_for_arabic_and_ltr_for_german() {
        let ar: serde_json::Value = serde_json::from_str(&i18n_boot("auto", r#"["ar-EG"]"#)).unwrap();
        assert_eq!((ar["lang"].as_str(), ar["dir"].as_str()), (Some("ar"), Some("rtl")));
        assert_eq!(ar["rtl"], serde_json::json!(["ar", "fa", "he", "ur"]));
        assert_eq!(ar["ftl"].as_str(), opensidian_core::i18n::ftl("ar"));
        let de: serde_json::Value = serde_json::from_str(&i18n_boot("de", "[]")).unwrap();
        assert_eq!((de["lang"].as_str(), de["dir"].as_str()), (Some("de"), Some("ltr")));
        assert_ne!(de["ftl"], de["en"], "German must not be the English table");
    }
    #[test]
    fn unsupported_cmds_is_the_table() {
        let v: Vec<String> = serde_json::from_str(&unsupported_cmds()).unwrap();
        assert_eq!(v, table::UNSUPPORTED);
        assert!(v.iter().all(|c| table::is_unsupported(c)));
    }
}
