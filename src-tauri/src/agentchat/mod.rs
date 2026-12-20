// SPDX-License-Identifier: GPL-3.0-or-later
/*! agent-core: the Agent core plugin ("agentchat" in code, "Agent" to the user) — a BYOK,
tool-calling chat in the left sidebar against any OpenAI-compatible chat-completions endpoint.
The name `agent` is taken by MCP (Settings › Agent access, `agentAccess`, ui/agent.js), so every
code id of this plugin is `agentchat` (config key `agentChat`, core-plugins.json `agent-chat`).
Design and threat model: design/agent-design.md.

- cfg.rs:  the `agentChat` key of ~/.opensidian.json (endpoints, models, prompt, per-vault
           sessions folder, the Agent's OWN tool policy in MCP's shape, chat grants), cfgstore only
- keys.rs: the API key per endpoint, OS keyring only (secrets::run, vault attribute "agentchat")
- cmds.rs: the tauri commands of Settings › Agent
*/
pub mod cfg;
pub mod cmds;
pub mod keys;
