// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* opensidian_core — the backend every front end shares (desktop via tauri,
   browser via crates/web, mobile later). Front ends are thin adapters: they
   turn their IPC (tauri::command, wasm-bindgen dispatch) into calls on this
   crate and supply a Vault implementation for file access. Nothing here may
   depend on tauri or on an OS-only API; it must build for
   wasm32-unknown-unknown. */
#![deny(unused_must_use)]

pub mod appcfg;
pub mod appearance;
pub mod b64;
pub mod bookmarks;
pub mod callout;
pub mod clock;
pub mod bases;
pub mod canvas;
pub mod datefmt;
pub mod drop;
pub mod filerec;
pub mod graphcfg;
pub mod graphq;
pub mod html;
pub mod imgserve;
pub mod i18n;
pub mod index;
pub mod links;
pub mod mdtable;
pub mod outline;
pub mod pasteimg;
pub mod props;
pub mod qscreate;
pub mod query;
pub mod render;
pub mod settings;
pub mod themes;
pub mod vault;
pub mod vaultzip;
pub mod wsmgr;
pub use vault::{block_ready, Entry, ErrKind, MemVault, Meta, VResult, Vault, VaultError};
#[cfg(not(target_arch = "wasm32"))]
pub use vault::StdFsVault;

/// Version of the shared backend; front ends report it so a UI talking to a
/// mismatched backend is visible in bug reports.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn version_matches_app() {
        assert_eq!(super::VERSION, "0.9.9");
    }
}
