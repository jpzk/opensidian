// SPDX-License-Identifier: GPL-3.0-or-later
/* Agent access (MCP): the app side of design/mcp-design.md §14 steps 2-4. The protocol,
   policy, tools, provenance and proposals are the pure crate opensidian-mcp-core
   (mcp-core/); this module is what only the app can do: settings in cfgstore, the
   socket and bridge, consent, and the Host built on vaultfs, the index and File
   recovery. */
pub mod cfg;
pub mod sock;
pub mod bridge;
pub mod comments; // #781: comments for agents, and comment files kept away from the note tools
pub mod host;
pub mod uiask;
pub mod http;
pub mod server;
#[cfg(windows)]
pub mod pipe_win;
#[cfg(test)]
mod page_consent_red;
#[cfg(test)]
mod pervault_red;
#[cfg(test)]
mod page_consent_tests;
pub mod denied;
#[cfg(test)]
mod denied_tests;
