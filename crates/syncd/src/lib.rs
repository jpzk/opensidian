// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! opensidian-syncd: the client side of sync around sync-core (plan M6) —
//! [`api::SyncApi`] with an in-process [`local::LocalEngine`] and an
//! [`ipc::IpcClient`] for the user-service daemon, plus the vault-folder
//! mapping ([`workdir`]). The Tauri backend embeds `LocalEngine`.
#![forbid(unsafe_code)]

pub mod api;
/// The CLI/daemon's file history: develop's File recovery store, compiled
/// from the app's own source (src-tauri/src/history/) UNCHANGED — one
/// implementation, no sync-specific change in it (operator rule on #238:
/// sync adapts to file history, not vice versa). The app records a sync pass
/// in its own store through [`local::HistSink`] (src-tauri/src/syncui.rs).
#[allow(dead_code)]
#[path = "../../../src-tauri/src/history/mod.rs"]
pub mod history;
#[cfg(unix)]
pub mod ipc;
pub mod local;
pub mod losers;
pub mod workdir;
