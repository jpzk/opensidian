// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! sync-core — the sync engine library. M1 scope: local file history
//! (content-addressed store OUTSIDE the vault, docs/sync/spec.md §6);
//! M2b: object containers — seal/open with zstd ([`object`], spec §3);
//! M3c: replica transports — HTTP(S) client + dir replica ([`transport`], spec §5);
//! M4a: commit DAG objects — signed batches + 4 MiB chunks ([`commit`], spec §4);
//! M4b: tip merge — DMP markdown, LWW, settings JSON, edit beats delete ([`merge`], spec §4.7).
//! M4c: sync engine — replicas as equal peers, set-union sync ([`engine`], spec §4.8).
//! M5: onboarding — create / join from words / pairing / move (burn) / destroy ([`vault`], spec §4.4–4.6) + device secret storage ([`keystore`]).
#![forbid(unsafe_code)]

pub use sync_crypto;
pub use sync_proto;

/// Local file history (docs/sync/spec.md §6) is NOT a sync-core module: it is
/// the File recovery core plugin's standalone store, crates/file-history, the
/// same crate the app uses. Re-exported so sync code names one store.
pub use file_history as history;

pub mod commit;
pub mod engine;
pub mod keystore;
pub mod merge;
pub mod object;
pub mod transport;
pub mod vault;
pub mod vaultfs;
