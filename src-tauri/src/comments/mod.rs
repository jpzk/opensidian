// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! Comments (#781): the storage core. One markdown file per message, a reply
//! is a file too. Commenting never changes the note itself.
//!
//! Everything here is GUI-free and has no global state. The app (UI and agent)
//! reaches it through one API, so there is one writer.
//!
//! - [`id`]: comment ids, `c-` + 8 Crockford base32 characters.
//! - [`author`]: who wrote a message. Built by the app from the channel a call
//!   came in on, never from an argument.
//! - [`clock`]: the local time in `created`.
//! - [`folder`]: the comment folder setting and its validation.
//! - [`file`]: parse and serialize one comment file. Properties the app does
//!   not know are kept byte for byte; a file with a newer `v` is read-only.
//! - [`store`]: the files on disk, all through `vaultfs` (no symlink is ever
//!   followed, every write is atomic).
//! - [`thread`]: which messages belong together (missing parents, loops).
//! - [`resolve`]: where the scope of a comment is in the current text, with
//!   [`diffmap`] (through the version commented on) and [`budget`] (time limit).
//! - [`pins`]: the note versions file history has to keep for open threads.
//! - [`index`]: note -> comments in memory, a part of the vault index.
//! - [`api`]: what the window and the agents can do with comments, and who may.
//! - [`refresh`]: the background pass over the comments of one note.
//! - [`units`]: file bytes, text and editor positions, converted only there.
//!
//! Comment files are untrusted input: another program, a sync or a person may
//! have written them. Every reader has a size limit and nothing here panics on
//! bad content.

pub mod api;
pub mod author;
pub mod budget;
pub mod clock;
pub mod diffmap;
pub mod file;
pub mod folder;
pub mod id;
pub mod index;
pub mod pins;
pub mod refresh;
pub mod resolve;
pub mod store;
pub mod thread;
pub mod units;

/// Format version this build writes. A file with a higher one is read-only.
pub const VERSION: u64 = 1;
/// A comment file above this is not read (and never written).
pub const MAX_FILE_BYTES: usize = 1024 * 1024;
/// The text of one message.
pub const MAX_TEXT_BYTES: usize = 64 * 1024;
/// The original quote a comment keeps. A longer passage: comment on the whole note.
pub const MAX_QUOTE_BYTES: usize = 512 * 1024;
