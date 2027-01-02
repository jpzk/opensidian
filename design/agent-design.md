# Agent (core plugin) — design

Status: in progress on branch `agent` (goal agent-core, spec 2026-12-20).
Clean room: nothing here comes from Obsidian. Community-plugin READMEs were
read for the idea of a sidebar chat; no code or text was taken from them.

The Agent is a bring-your-own-key, tool-calling chat in the LEFT sidebar. It
talks to any OpenAI-compatible `chat/completions` endpoint with streaming and
works on the open vault through the SAME tools and the SAME policy code as
Agent access (MCP, design/mcp-design.md), with its OWN configuration. It is
not the MCP plugin and works with MCP off.

Code id `agentchat` everywhere (the word "agent" is already taken by the MCP
pane: `ui/agent.js`, config key `agentAccess`, locale ids `agent-*`):
Rust `src-tauri/src/agentchat/`, UI `ui/agentchat.js` + `ui/agentchat.css`,
locale ids `agc-*`, settings pane `agentchat`, config key `agentChat`,
core plugin id `agent-chat`. The user sees "Agent".

## 1. Principles

1. Rust owns the loop, the network, the key, every permission and every
   write. The webview renders and forwards clicks; it is never a trust
   boundary (`withGlobalTauri`, community plugins share the page).
2. The vault owns the conversation: sessions are plain markdown files the
   user can read, edit, sync and delete. A file can never grant anything.
3. The API key lives only in the OS keyring. It is never in
   `~/.opensidian.json`, never in a vault, never in a session file, never
   sent back to the page.
4. No new crate: HTTPS goes through what the app already links (libsoup on
   Linux, WinHTTP on Windows, `/usr/bin/curl` on macOS).
5. Default off. The core plugin is off until switched on; tool permissions
   start at Read mode.

## 2. Architecture

```
 webview (ui/agentchat.js)            Rust (src/agentchat/)
 ─────────────────────────            ───────────────────────────────────
 sidebar list / chat log  ──invoke──▶ cmds.rs   agentchat_* commands
 permission card buttons  ──invoke──▶ perm.rs   pending table, nonce check
 Settings › Agent         ──invoke──▶ cfg.rs    agentChat config (cfgstore)
                                      keys.rs   keyring (secrets::run)
       ◀── events "agentchat:ev" ──── run.rs    one loop thread per session
            (emit_to window label,    llm.rs    request body, SSE parser,
             payload.session)                   delta assembly, retries
                                      net.rs    streaming POST per platform
                                      tools.rs  mcp-core Server<VaultTools>
                                                + AppHost + notify_user
                                      md.rs     session markdown write/parse
```

### 2.1 The loop (run.rs)

One thread per running session; at most one run per session at a time.

1. Build `messages`: system prompt (cfg §5c) + the session's history
   (parsed from its file) + the new user message.
2. `tools` = `mcp_core::tools::definitions(&policy)` for every tool the
   Agent's policy would expose in its HIGHEST mode (so a refused tool can be
   asked for inline) plus `notify_user`; converted to OpenAI function schemas.
   The tool list is appended by Rust; it is not part of the editable prompt.
3. POST `{base}/chat/completions` with `stream: true`, `model`, `messages`,
   `tools`, `tool_choice: "auto"`. Read SSE: each `data:` line is a JSON
   chunk; `data: [DONE]` ends. Text deltas are forwarded at once as
   `delta` events; `tool_calls[i]` deltas are assembled by `index`
   (id + name once, `arguments` concatenated), so parallel calls work.
4. `finish_reason == "tool_calls"`: run every call IN ORDER, append the
   assistant message (with `tool_calls`) and one `role: "tool"` message per
   call, loop. Otherwise the turn is done.
5. Max steps (default 24 model calls per user message): stop with a notice.
6. Cancel: an `AtomicBool` per session, checked between SSE reads and before
   every tool call; the HTTP read is cancellable (soup `Cancellable`).
7. Errors: 429 and 5xx retry with backoff 1 s, 2 s, 4 s (honouring
   `Retry-After` up to 30 s), then an error card. Any other 4xx = an error
   card with the status and the endpoint's message (truncated, never
   headers). A 400 whose message mentions tools/functions, or a 200 stream
   from a request with tools whose model says tools are unsupported, is shown
   as "model <id> does not support tool calling"; there is NO retry without
   tools.

### 2.2 Network (net.rs)

- `https://` any host; `http://` only to a loopback address (127.0.0.0/8,
  ::1, `localhost`) — local servers (llama.cpp, Ollama, the test mock) — so a
  key never crosses a network in the clear.
- Linux: `soup::Session` + `Message` (redirects OFF: a redirect is an error,
  the key must not follow it), body as bytes, `Authorization: Bearer <key>`
  added in Rust, response read chunk by chunk from the input stream into the
  SSE parser. Windows: WinHTTP (`http_win::agent_send`: redirects, cookies,
  autologon and WPAD off, TLS 1.2+, answer believed only with a server
  certificate) read loop. macOS: `/usr/bin/curl --no-buffer --max-redirs 0
  --config -`: URL, headers (the key) and body go in a curl config on STDIN,
  never argv (`ps` cannot see the key).
- Caps: 120 s per I/O (connect, first byte, each read), 10 min per stream,
  1 MiB per SSE line, 64 MiB per response, 8 MiB per request, 4 MiB per tool
  call's arguments, 64 parallel calls; 16 KiB of an error body.
- Offline switch (`net_allowed`) asked before every request; URL re-checked
  (`net::check`). Refusals (offline, URL rule, redirect) are not retried.
- Redaction: every error text that can reach a card, event, log or session
  file passes `net::redact` (the endpoint's key and any `sk-…` token become
  `<redacted>`): an endpoint that echoes the key in a 401 cannot leak it.
- Cancel: `net::Cancel` = flag + an armed abort (GCancellable on Linux, kill
  curl on macOS; Windows checks the flag between reads).

### 2.3 Tools (tools.rs)

- The executor is mcp-core's `Server<VaultTools>` with the Agent's own
  `Policy` (cfg §5e), the app's `AppHost` (vaultfs writes, File recovery
  snapshot before every direct edit — refused with "File recovery must be on"
  when it is off), called with the same JSON-RPC `tools/call` MCP uses. Mode,
  per-tool switch, rate limit, input schema, folder filter and command
  allowlist are therefore enforced by the identical code.
- Offered to the model: `tools::offered` = mcp-core's definitions for the
  Agent's policy raised to Edit mode with no tool switched off (a refused tool
  is asked about inline, §3), minus `provenance_claim` and `agent_inbox_wait`
  (they belong to external MCP sessions) and minus the proposal tools
  (`tools::NO_REVIEW`: `note_propose_*`, `canvas_propose`, `note_comment`,
  `proposal_status` / `_withdraw`): the app has no surface yet to review,
  accept or reject a proposal, so for the Agent they were dead ends (live run
  agent-live: "append a line" -> `note_propose_edit`, nothing written, the
  user told to "approve it"). The inline card is the Agent's review step; a
  call to a proposal tool is refused with a pointer to the direct tool.
  Descriptions are the Agent's (`tools::agent_text`): when to use the tool and
  what it returns. MCP's texts are for external agents (they prefer proposals,
  which the Agent does not offer). `command_run` only with a non-empty
  command allowlist, as in MCP. The policy itself is re-read from config
  before EVERY call (`Server::set_policy`), so a Settings change or a revoked
  grant is in force for the next call of a running session.
- One mcp-core `Server` + `AppHost` (writer `agent:Opensidian Agent` in File
  recovery) per chat session, so rate limits are per session like MCP's. The
  vault state is MCP's runtime state when MCP's runtime exists, otherwise the
  Agent's own in-memory state (it holds no proposals: none are offered).
- `notify_user(title, message)` is the one Agent-only tool: an in-app notice,
  an OS notification, and an unread badge on the session. Capped at 200/1000
  chars and 6 per minute per session. OS notification without a new crate:
  Linux = `org.freedesktop.Notifications.Notify` over the session bus (gio,
  already linked through libsoup), macOS = `/usr/bin/osascript` with a fixed
  script and the texts as argv (model text is never AppleScript source),
  Windows = the in-app notice only. Sent from a helper thread, so a missing
  notification daemon never stalls the loop.
- `web_search(query)` (websearch.rs, #731) is optional and OFF by default: it
  is offered only while Settings › Agent › Web search holds the address of a
  SearXNG server (`agentChat.webSearch.base`). Every search asks inline in every
  mode, with the server and the exact query on the card and no "Always allow"
  (the request has no grants; perm.rs refuses that answer). Allowed, Rust sends
  one `GET <server>/search?q=<query>&format=json` through net.rs (offline
  switch, https or loopback, no private address, no redirect, no key, no
  cookie), at most 15 s (on Windows per network step) and 1 MiB. An empty or
  too long query is refused without a card. The model controls only the value
  of `q`.
  Up to 10 hits come back as plain text, marked as text from the web.
  Prompt injection: a hit can still try to steer the model, but each further
  search and every write outside Auto edit needs the user's click.
- The seam for §3: mcp-core's `DeniedHook` is set per call to `tools::Ask`
  with the call's own parsed arguments and a `Stop` that the run's cancel
  fires, so a pending inline permission ends at once on Stop.
- The sessions folder (§6) is write-protected for the Agent's own tools: a
  write tool (`note_edit`, `note_create`, `canvas_edit`, the `*_propose_*`
  tools, `note_comment`) whose path is inside it is refused before the
  executor runs, unless the user switched "Agent may write its own session
  files" on.
  While the sessions folder is in `agent/` (the default is), the rest of `agent/`
  (`SYSTEM.md`, `prompts/`, older chats) is refused as well, also with that
  switch on: the switch and its consent are about the sessions folder only.

## 3. Inline permissions (perm.rs) — threat model

A tool call the Agent's policy refuses PAUSES the loop. mcp-core's
`DeniedHook` (the seam MCP's native denied dialog uses) is replaced by one
that creates a pending request and blocks the loop thread until it is
answered, cancelled, or its TTL (10 min) passes (= Decline).

Pending request (Rust only): `{nonce, session, window, tool, args_hash,
grants, created}`; nonce = 128 bits from the OS RNG (hex); args_hash =
sha256(tool + "\n" + canonical JSON of the args: keys sorted, no spaces).
The page gets a card event: tool, a bounded args preview, a diff for writes
(built in Rust from the call's own hunks / content, bounded), and `{nonce, args_hash}`.
At most 64 requests are open at once (more = declined at once).

`agentchat_perm_answer(session, nonce, args_hash, answer)` succeeds only if
a pending request with that nonce exists, its session equals `session`, its
window is the CALLING window (derived from the IPC, not an argument), its
args_hash equals `args_hash` (constant-time compare), and the TTL holds. The
request is removed on the first answer: single use, no replay, no answer for
another session or for other arguments. Everything else is refused and
logged (`[agentchat] perm: rejected <why>`), the request stays pending.

- Allow once: the call runs once with the grants (`Decision::AllowOnce`),
  nothing stored.
- Decline: the call returns a tool error "declined by the user" to the model,
  which may continue.
- Always allow: additionally ONE native consent window (consent.rs, default
  Cancel) naming the vault, the tool and the change as before -> after. Only
  its Allow stores the grant (cfg §5e grants list) + an audit line
  `[agentchat] grant <vault id> <grant>` + a toast. Cancel = nothing stored,
  the card stays.

Residual risk, stated: code running in the page (a community plugin in a
trusted vault) receives the card events too and could press Allow once or
Decline for a pending call — the nonce binds an answer to ONE call, it does
not authenticate the clicker. That is why every PERMANENT change needs the
native window, a page can only ever affect the one call it can see, and a
restricted-mode vault runs no plugin code at all. Grants, nonces and pending
requests are never read from a session file (§6) or from the vault.

Background sessions waiting on permission show a "needs permission" badge in
the session list and raise a notice + OS notification.

## 4. Settings › Agent (cfg.rs, keys.rs)

Stored in `~/.opensidian.json` key `agentChat`, written only through
cfgstore (`Op::AgentChat`); a generic write naming the key is refused like
`agentAccess`. Nothing is read from a vault.

```
agentChat: {
  endpoints: [{id, name, base}],             // id: [a-z0-9-], base: https or loopback http
                                             // key absent = never edited: the presets (#761)
  models:    [{id, endpoint, model, name}],  // the whitelist the picker offers
  defaultModel: <model entry id>,
  prompt:    {mode: "text"|"note", text?: string, note?: "agent/SYSTEM.md"},
  vaults: { <filehist::vault_id>: {
      ident: "<dev>:<birth>",                // folder identity: a record of another folder at
                                             // the same path reads as the defaults (no grants)
      folder: "agent/transcripts",           // sessions folder (§6)
      policy: {served, mode, toolsOff, commands, include, exclude},  // MCP's record shape,
                                             // read/written by mcp::cfg code; served=false
                                             // ("Read all" off) = every vault tool off
      ownFiles: false,                       // may the Agent write its session files
      grants: [ {grant, at} ] } } }
```

- a) Endpoints: name + base URL. The key per endpoint goes to the OS
  keyring (`secrets::run`, vault attribute `agentchat`, key id
  `ep-<endpoint id>`), a namespace no vault path can name, so
  `app.secretStorage` of a trusted vault cannot read it. The page only ever
  sees `keySet: bool`; Replace / Clear. Changing the base URL of an endpoint
  that has a key needs the native window (the key would go to the new host).
  A fresh Agent lists three local servers (`cfg::PRESETS`, #761): vLLM
  `http://localhost:8000/v1`, LM Studio `http://localhost:1234/v1`, Ollama
  `http://localhost:11434/v1`. None is active and none is contacted until the
  user picks it. They are shown while `endpoints` was never written; the first
  endpoint or model change stores them with it. A stored list, also an empty
  one, is never touched, so a removed preset stays removed.
- b) Models: endpoint + model id + display name; "Fetch models" asks
  `{base}/models` in Rust and offers the ids. One default.
- c) System prompt: a shipped default (Rust constant), editable text,
  "Reset to default", or "use a vault note" (path); a missing note -> the
  default + a warning in the session. Its sha256 goes into the session
  frontmatter.
- d) Sessions folder, default `agent/transcripts` (leading `/` stripped, vault-relative,
  no dot components). A change applies to new sessions; the pane offers to
  move existing session files.
  The default was `agent` before #721. There is no migration: chats saved in
  `agent/` stay on disk and are not listed. A folder the user set is kept. The
  folder is created when the first chat is saved.
- e) Tools / permissions: the MCP pane's rows (mode, read/write, tools,
  commands, folders) over the Agent's own policy; every change through the
  native confirm window like MCP. Read all is off until the user turns it on
  (#717: no stored policy = served false). Plus the list of permanent grants made
  from chat, each revocable.
- b) to e) are under Advanced, folded each time the pane opens (#710), with no
  Save button (#713): a press saves at once, a text field when it is left.
  Rust validates; a refused value stays in its field with the reason.

Commands (src/agentchat/cmds.rs): `agentchat_cfg_get` (read, vault from the
window), `agentchat_cfg_set`, `agentchat_policy_set`, `agentchat_key_set`,
`agentchat_key_clear`, `agentchat_models_fetch` (GET {base}/models of a STORED
endpoint with its keyring key; nothing written). The page is ui/agentchat-settings.js
(pane id `agentchat`; the MCP pane keeps `agent`). Every write needs the core plugin on for the calling
window's vault (Rust reads core-plugins.json). Native confirm
(`consent::Kind::AgentChat`, title "opensidian: allow Agent change?", default
Cancel) before: every tool-policy change (up and down, as MCP), "own session
files" on, a key stored / replaced / cleared, a keyed endpoint pointed at
another base URL or removed. Names, models, the default model, the prompt,
the sessions folder and revoking a grant grant nothing and are written
directly. Grants are never added from a page (only perm.rs, after its own
native confirm).

The core plugin switch (Settings › Core plugins, default off) is per vault in
`.obsidian/core-plugins.json` like the other core plugins. Turning it on in a
synced vault grants nothing: endpoints, keys and the policy are app-side.

## 5. Sessions as markdown (md.rs)

One file per session in the sessions folder, named by the start time (local
clock, UTC offset in the frontmatter): `agent/transcripts/2026-12-20T19-16-28.md` — no
`:` (Windows / Android sync), `-2`, `-3`, … on a collision.

```
---
title: Rename the meeting notes
created: 2026-12-20T19:16:28Z
updated: 2026-12-20T19:18:02Z
model: gpt-mini            # model entry DISPLAY name
endpoint: Local            # endpoint NAME, never the URL with a key, never the key
system_prompt_sha: 3f1c…   # sha256 of the prompt text used
status: idle               # idle | running | waiting | error
---

## User

Rename meetings/2026-12.md to …

## Assistant

I will read the note first.

> [!tool]- note_read
> args: {"path":"meetings/2026-12.md"}
> result: {"path":"meetings/2026-12.md","text":"…"}  (cut at 2000 chars)

- permission: note_edit meetings/2026-12.md — allowed once

Done.
```

- Sections: `## User` / `## Assistant` at column 0; a heading of that exact
  text inside a message is escaped as `\## User` on write and unescaped on
  read, so the format round-trips.
- Tool calls: an Obsidian-style collapsed callout `> [!tool]- <name>` with
  `args:` (one line of JSON) and `result:` (truncated); `error:` instead of
  `result:` for a failed call. Permission outcomes: list lines
  `- permission: <tool> <target> — allowed once | declined | always allowed`.
- Writes: whole-file atomic replace through vaultfs at message boundaries
  (user message, end of each assistant step, each tool result) and at most
  every 2 s while streaming — never per token.
- The session list is a scan of the folder: frontmatter `updated`, else the
  file mtime, newest first; files synced from other devices appear.
- Opening a session parses it back into the chat log and the model history;
  the user can continue it. Tool results are given back to the model as the
  truncated text in the file.
- Never read from a session file: grants, nonces, pending permissions,
  endpoint URLs, keys. `status: waiting` in a file is shown, nothing else.
- Remove (#720) = the session leaves the list, after a confirm; its file stays in the vault, untouched.
  Remembered as a path in the app config (`agentChat.vaults.<id>.removed`: this device, bound to the
  folder), never in the note. A message sent to it lists it again. The file is deleted in the file
  explorer, like any note.
- Commands (sess.rs; the session id is the vault-relative path, accepted only as a direct
  `.md` child of the configured folder): `agentchat_sessions` (list + running / waiting),
  `agentchat_session_new(tm)` (free name from the window's local time; the file is written
  with the first message), `agentchat_session_open(path)`, `agentchat_send(path, text,
  model?)` (model: the picker's whitelist id, else the file's display name, else the
  default), `agentchat_stop`, `agentchat_session_model` (frontmatter only, refused while
  running), `agentchat_session_delete` (out of the list, no file change),
  `agentchat_sessions_move(from)` (the offer after a folder change; stock move per file).
- The writer (md::Writer) sits between the run and the window on the `Emit` seam; the
  permission card's `perm` / `perm_end` events pass through it too, so outcomes are logged.

## 6. UI (ui/agentchat.js, ui/agentchat.css)

- A left sidebar tab with Lucide `orbit` (icons.js registry, Lucide 1.70.0;
  Lucide has no asteroid), right of Bookmarks. First click with no sessions
  opens a new session; otherwise the session list (title, relative time,
  spinner while running, unread badge, "needs permission" badge, remove).
- In a session: back to the list, New session, the chat log (user / assistant
  bubbles, assistant markdown through our renderer, tool blocks collapsed,
  permission cards inline, error cards), the prompt box, the model picker
  (whitelist only; changes the session's model, stored in its frontmatter),
  Stop while running.
- Mentions (#714): `[[` in the prompt box lists the files of the vault (`list_notes`, the canvases,
  `qs_files`; hidden files are never listed). A pick writes `[[<vault path with extension>]]`, the
  exact path the tools take (VaultPath). It is text: a mention reads nothing and grants nothing,
  the tool policy and the permission cards decide as for any other path (`ui/agentcomplete.js`).
- Saved prompts (#723, prompts.rs, docs/agent-prompts.md): `/` as the first word lists the notes
  directly in `agent/prompts` (`agentchat_prompts`: name + first line). `agentchat_send` replaces
  `/name` with the text of that note + the rest of the message, once, before it is stored: the
  file, the chat and the model have the same text. The typed name is only compared with names of
  the index and never becomes a path; the read is vaultfs (no symlink, 64 KB). No match = sent as
  typed. It is a user message and grants nothing.
- Leaving a session does not stop it.
- Strings: Fluent, ids `agc-*` in every locale.
- Implementation (item 7): `ui/agentchat.js` + `ui/agentchat.css`; tab `#stab-agent` (hidden
  while the core plugin is off, `agentchat_cfg_get.enabled`), pane `#pane-agent`, main.js
  `SPANES.agent` → `__osAgentChat.show()`. The page keeps per-session view state only (items,
  live text, running / waiting / unread) built from `agentchat:ev`; every decision is Rust's.
  Assistant markdown goes through the Rust `render` command (raw HTML demoted to text); a link in
  the log never navigates the webview (a wiki link opens its note). Delete asks inline (row turns
  into Delete / Cancel). Census `[agc:<on>|<view>|n<rows>|r<running>|w<waiting>|u<unread>|
  c<cards>|m<msgs>|<model>]` (census.js) for the harness phases.

## 7. Tests

Rust unit tests per module (SSE parser + delta assembly, retries, tool-call
round trip against an in-process mock, permission nonce/hash/session/TTL,
markdown round trip + file names + tampered files, config validation, key
never in config). Harness phases (private repo, mock OpenAI server):
agent-sidebar, agent-stream, agent-tools, agent-perm (+ mutation: no nonce
check -> red), agent-md, agent-models, agent-bg, agent-sysprompt.
