// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* opensidian_web — wasm-bindgen entry points for the browser build. The UI's
   window.__TAURI__.core.invoke(cmd, args) is routed here by web/tauri-shim.js.
   This crate only adapts JS <-> opensidian_core; logic belongs in core. */
#![deny(unused_must_use)]

use wasm_bindgen::prelude::*;

/// Backend version (opensidian_core::VERSION), for the shim's boot log.
#[wasm_bindgen]
pub fn core_version() -> String {
    opensidian_core::VERSION.to_string()
}
