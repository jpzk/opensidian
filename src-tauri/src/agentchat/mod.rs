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
- net.rs:  the streaming HTTP client (libsoup / WinHTTP / curl), no redirects, key in Rust only
- llm.rs:  chat-completions protocol: request body, SSE reader, tool_calls assembly, retries
- run.rs:  the agent loop thread per session (steps cap, cancel, events "agentchat:ev")
- tools.rs: the tools: mcp-core Server<VaultTools> with the Agent's policy, notify_user,
           the sessions folder write-protected, the inline-permission seam (Ask)
- websearch.rs: the optional web_search tool (SearXNG server set in Settings, off by default)
- perm.rs:  inline permissions: Rust-owned pending requests (nonce, TTL, session, window,
           args hash), the answer command, Always allow behind the native confirm
- md.rs:    sessions as markdown in the vault: file name, format (render/parse), history for the
           model, the session list, the debounced Writer on the run's Emit seam
- pmode.rs: the per-session permission mode (Ask first / Auto edit / Read only), in-process only
- prompts.rs: saved prompts, "/name" -> the note agent/prompts/name.md (#723)
- comment.rs: the agent called from a comment (#781): the same loop and tools, the thread as the
           request, the answer as a reply in the thread; no session file
- sess.rs:  the chat session commands (list, new, open, send, stop, model, delete, move, rename,
           mode)
*/
pub mod cfg;
pub mod cmds;
pub mod keys;
// the session commands (send / stop, md.rs) wire these up; until then parts are unused
#[allow(dead_code)]
pub mod llm;
#[allow(dead_code)]
pub mod net;
#[allow(dead_code)]
pub mod run;
#[allow(dead_code)]
pub mod tools;
pub mod websearch;
#[allow(dead_code)]
pub mod perm;
#[allow(dead_code)]
pub mod md;
pub mod pmode;
pub mod comment;
pub mod prompts;
pub mod sess;
