// SPDX-License-Identifier: GPL-3.0-or-later
//! opensidian MCP core: everything of the agent-access feature that needs
//! no GUI, no socket and no async runtime. See README.md.

pub mod paths;
pub mod host;
pub mod policy;
pub mod tools;
pub mod protocol;
pub mod hunks;
pub mod diff;
pub mod provenance;
pub mod proposals;
pub mod canvas;
pub mod vault;
pub mod comments;
pub mod exec;
pub mod names;
#[cfg(test)]
mod denied_tests;
