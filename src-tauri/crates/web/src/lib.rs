// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* opensidian_web — wasm-bindgen entry points for the browser build. The UI's
   window.__TAURI__.core.invoke(cmd, args) is routed here by web/tauri-shim.js.
   This crate only adapts JS <-> opensidian_core; logic belongs in core.
   - backend.rs: the command router (plain Rust, unit-tested on a MemVault)
   - table.rs:   the desktop-only command classes of docs/web/commands.md
   - opfs.rs:    the Vault trait on OPFS (wasm32 only)
   JS API (wasm-bindgen --target web):
     await init("vault")                 open OPFS:/vault, build the index
     await dispatch(cmd, JSON.stringify(args))   resolves with the command's
       value, rejects with its error string (like a tauri command Result) */
#![deny(unused_must_use)]

pub mod backend;
pub mod table;
#[cfg(target_arch = "wasm32")]
mod opfs;

use wasm_bindgen::prelude::*;

/// Backend version (opensidian_core::VERSION), for the shim's boot log.
#[wasm_bindgen]
pub fn core_version() -> String {
    opensidian_core::VERSION.to_string()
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
                let b = Backend::open(Box::new(v), &format!("/opfs/{dir}")).await;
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
