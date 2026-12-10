# Agent access (MCP) — design

Status: draft, not implemented. Branch `mcp`.

opensidian ships an MCP server as a core feature so a local agent
(Claude Code, Claude Desktop, any MCP client) can read the vault, steer
the UI and propose edits, without ever getting raw access to the
webview, the filesystem outside the vault, processes or the network.

## 1. Principles

1. **Intents, not puppetry.** The agent calls typed, schema-checked verbs.
   It never sees the DOM, selectors, JS eval, or paths outside the vault.
2. **Rust is the trust boundary.** The MCP host lives in the Rust core,
   not in the webview and not in the community-plugin JS API.
3. **Off by default, controlled from the GUI only.**
4. **Always visible.** Nothing the agent does to the GUI happens unseen.
5. **Reversible.** Every agent write is snapshotted and undoable.
6. **No ambient power.** No spawn, network, plugin install/trust, security
   settings or secrets verbs exist at all — not behind a flag.
7. **Harness-neutral.** Any MCP client must be able to use it — Claude
   Code, Codex, Gemini CLI, Cursor, VS Code, Zed, Goose, opencode and
   others. Claude-specific features are additions, never requirements.

## 2. Architecture

```
agent (Claude Code etc.)
   │ stdio
opensidian --mcp   (bridge)
   │ unix socket, 0600
Rust core: McpHost
   ├ policy + consent + audit
   ├ vault ops (existing fns)
   └ emit "agent:intent" ──▶ UI
                  fixed switch, no eval
```

- `McpHost` (new `src-tauri/src/mcp/`): MCP protocol handling, policy,
  verb dispatch, audit. Verbs call the same Rust functions that back the
  existing tauri commands; they do not go through the plugin JS layer.
- Transport: a Unix domain socket, mode 0600, in a per-user private
  directory (paths per platform in §9). No TCP port.
- Bridge: `opensidian --mcp` is a thin stdio↔socket relay, so clients
  that expect a stdio server can launch it. It never starts the app.
  - Access disabled → exits with "Agent access is off — enable it in
    opensidian Settings › Agent access".
  - App not running → exits with a clear message.
- UI actions: Rust emits a typed `agent:intent` event; the frontend
  handles it with a fixed `switch` over known intents. Unknown intents
  are dropped and logged.
- Protocol revision: stay on the MCP revision before 2026-07-28 for now
  (Claude Code's v2 runtime does not register channel servers that
  negotiate 2026-07-28; see §6).

## 3. GUI: Settings › Agent access

Its own Settings page (the stock "Core plugins" tab is removed in
opensidian), plus command-palette entries "Agent access: enable/disable".

- **Master switch**, default off. Enabling asks a native confirm (same
  mechanism as `consent.rs`, Deny default). Disabling is instant, no
  confirm.
- **Status**: stopped / listening / N agents connected.
- **Connect snippet** with copy button, matched to the install type:
  - Linux native/AppImage: `claude mcp add opensidian -- opensidian --mcp`
  - macOS: `claude mcp add opensidian -- /Applications/opensidian.app/Contents/MacOS/opensidian --mcp`
  - Flatpak: `claude mcp add opensidian -- flatpak run --command=opensidian dev.koto.opensidian --mcp`
  - plus copy buttons for Codex (`codex mcp add opensidian -- …`),
    Gemini CLI, and a generic `mcpServers` JSON block for Cursor, VS Code,
    Claude Desktop, Zed and others (§10)
- **Per-vault policy**: access tier (§4), folder include/exclude scopes,
  `command_run` allowlist.
- **Clients**: approved agents (name, vault, tier, last seen), revoke
  each, "Disconnect all".
- **Activity**: link to the activity feed (§7).

### Lifecycle

- Enable → create socket, accept connections.
- Disable → stop accepting, close every session with
  "access disabled by user", remove the socket.
- First connection of a client to a vault → native consent: "Allow
  <client> to access <vault> at <tier>?" Deny default. Approval issues a
  per-client token bound to the vault's trust key.

### Where state lives

Switch, tokens, tiers and grants live in the **app config (cfgstore)**,
never in `.obsidian/`. A synced, shared or downloaded vault must not be
able to switch agent access on or raise its tier — same reasoning as
vault trust and spawn grants. Folder scopes may be stored per vault, but
only the app can enable access or raise a tier.

## 4. Verbs, by tier

Tiers are per vault and opt-in. Raising a tier goes through the native
"lower protection" confirm. Default on first enable: Read + Navigate.

1. **Read**
   - `vault_search`, `note_read`, `note_outline`, `links_backlinks`,
     `tags_list`
   - `workspace_state`: open tabs, active note, selection as line range
     (text only on request)
   - notes as MCP resources (`note://<path>`)
2. **Navigate** (UI only, no data change)
   - `ui_open_note(path, line?, split?)`, `ui_reveal_in_tree`,
     `ui_search(query)`, `ui_open_graph(local?)`, `ui_close_tab`
3. **Propose edits** (default write mode)
   - `note_propose_edit(path, base_hash, patch)`,
     `note_propose_create(path, content)`
   - returns a proposal id at once; the diff is shown, attributed, for
     Accept/Reject; `proposal_status(id)` reports pending / accepted /
     rejected / conflict. No call blocks on the user (see §10).
   - `base_hash` mismatch (user edited since) → refused.
4. **Direct edits** (separate native confirm to enable)
   - same verbs without review; a File recovery snapshot is taken first.
5. **Commands**
   - `command_run(id)` for allowlisted command-palette ids only.

### Never exposed

Process spawn, network, opening links, plugin install/enable/trust,
Settings › Security, secrets/keychain, anything outside the vault.

### Limits

- Path scope checked in Rust with the same no-symlink, in-vault rules
  as `plugins.rs`.
- Read size caps (`read_checked` pattern), bounded in-flight queue
  (`MAX_IN_FLIGHT` pattern), per-client rate limit.
- Note contents are untrusted input to the agent (prompt injection).
  With no network or spawn verbs, the worst case is a wrong edit, which
  is reviewed or snapshotted.

## 5. Agent → user, user → agent

The agent's answers to a push come back through a `reply` tool and show
in the activity feed / a side panel. They never land in a note except
through the edit rules of §4.

"Send to agent" (editor context menu, command palette) queues the
selection or note plus an instruction. Nothing leaves without a click,
and every item appears in the feed.

## 6. Push delivery

1. **Claude Code channels** (research preview, verified in docs
   2026-12): the server declares `capabilities.experimental
   ['claude/channel'] = {}` and emits `notifications/claude/channel`
   with `content` and `meta` (keys: letters, digits, underscore only),
   e.g. `{note, line_from, line_to, vault}`. Claude acts in the running
   session immediately.
   - Custom channels need
     `claude --dangerously-load-development-channels server:opensidian`
     until allowlisted.
   - Needs claude.ai or Console auth; Team/Enterprise need
     `channelsEnabled` from an admin.
   - Do **not** declare `claude/channel/permission`: opensidian must not
     approve the agent's tool use.
2. **Fallback for any client**: `agent_inbox_wait(timeout)` long-poll
   tool that returns the next queued item, or empty after the timeout
   (capped at ~30 s; the agent simply calls again).
3. Passive: pending items visible via `workspace_state` on the next turn.

## 7. Visibility

Rule: the agent never does anything in the GUI that the user can't see.

### Presence

- **Connected, idle**: small neutral status-bar badge + window title
  suffix "— agent connected" (set from Rust, so plugin CSS can't hide
  it). No border, no colour, nothing animated.
- **Acting**: an agent-coloured workspace border fades in when a GUI
  action starts, stays through a burst, fades out ~1.5 s after the last
  action. Badge switches to its active state.
- **Read-only calls** (search, read): no border; activity-feed entry and
  a brief badge flicker only.

### Per-action attribution

- Navigation: toast ("Agent opened Projects/plan.md"), brief highlight
  of the touched tab / tree item.
- Agent marker: a distinct agent-coloured caret/range when the agent
  points at a location, never mistaken for the user's cursor.
- Proposed edits: attributed diff.
- Direct edits: inserted/changed text stays agent-highlighted until the
  user has seen it; unreviewed tabs get a dot.
- Undo: each agent action is a separate, labelled undo step, never
  merged with user typing.

### Activity feed

Live side panel of every MCP call: time, client, verb, target, result,
links to note / diff / snapshot. Disconnect button. It is the readable
view of the audit log.

### Pacing and focus

- Minimum gap between GUI actions (~300 ms); bursts coalesce into one
  toast ("Agent opened 4 notes").
- Window minimized/hidden/other workspace → GUI actions are held and a
  system notification says "Agent wants to open X". Read calls proceed
  (and appear in the feed).
- While the user is typing, the agent cannot switch tabs or move the
  caret; navigation opens in a background tab or waits for a typing
  pause, announced either way.
- No silent verbs and no setting that hides the feed. Toasts can be
  reduced to feed-only; badge and window title cannot be turned off.

## 8. Open questions

- Default write mode: propose (current choice) vs direct + snapshot.
- Token storage format in cfgstore and revocation UX details.
- Exact colour tokens (must be our own, recorded in `ui/census.js`).
- Whether `ui_*` verbs should be grantable per verb, not only per tier.
- Windows (named pipe) is out of scope for now; Linux and macOS are the
  targets.

## 9. Platforms: Linux and macOS

Both are first-class targets from phase 1. Windows is out of scope for
now. Everything platform-specific sits behind small `cfg` shims; the
MCP host, policy, verbs and UI are shared.

### Socket location

- Linux: `$XDG_RUNTIME_DIR/opensidian/mcp.sock` (tmpfs, per user, 0700).
  Flatpak: `$XDG_RUNTIME_DIR/app/dev.koto.opensidian/mcp.sock`, which
  the host side can reach.
- macOS: `$TMPDIR/opensidian/mcp.sock`. `$TMPDIR` is the per-user
  `/var/folders/...` directory, already private to the user. Keep the
  full path under macOS's 104-byte `sun_path` limit; if it would
  exceed it, refuse to start with a clear error rather than truncate.
- Both: parent dir 0700, socket 0600, and the server checks the peer's
  uid on every connection (`SO_PEERCRED` on Linux, `getpeereid` /
  `LOCAL_PEERCRED` on macOS) and drops anything that isn't the same user.
- The bridge finds the socket by the same rule, so no path is ever
  configured by hand.

### Bridge binary

- Linux: the installed `opensidian` binary, or via
  `flatpak run --command=opensidian dev.koto.opensidian --mcp`.
- macOS: `opensidian.app/Contents/MacOS/opensidian --mcp`. The `--mcp`
  path must return before any AppKit/tauri setup, so it never shows a
  Dock icon or a window.

### Native pieces

- Consent dialogs: reuse `consent.rs` as is — GTK on Linux, the
  existing NSAlert sheet (`macos::consent_alert`) on macOS.
- Window title suffix: set through tauri on both; on macOS also show it
  in the window's subtitle so it stays visible in a unified toolbar.
- "Window hidden" detection (for holding GUI actions): GTK window state
  on Linux, `NSWindow.occlusionState` on macOS.
- System notifications ("Agent wants to open X"): libnotify / portal
  on Linux, `UNUserNotificationCenter` on macOS, both through `objc2` /
  existing deps — no new crate unless unavoidable.

### Sandboxing

- Linux: the socket dir must be in landlock's allowed write roots
  (`sandbox.rs`), and in the Flatpak it lives under the app's own
  runtime dir, so no extra `finish-args` are needed.
- macOS: no extra entitlement needed for a socket under `$TMPDIR`.

### Testing

- The policy, verbs and protocol tests are platform-neutral `cargo
  test`.
- Socket, peer-credential and bridge tests run on both Linux and macOS
  in CI.

## 10. Harness compatibility

Requirement: opensidian's MCP server works with as many agent harnesses
as possible. Claude Code is one client among many; nothing may depend
on a feature only one harness has.

Targets include Claude Code, Claude Desktop, OpenAI Codex (CLI and IDE),
Gemini CLI, Cursor, VS Code agent mode, Windsurf, Zed, Cline, Continue,
Goose, opencode and LM Studio — anything that can launch a stdio MCP
server.

### Rules that keep it portable

- **stdio first.** The bridge is a plain stdio server; every client
  supports it. A Streamable HTTP endpoint is not planned (it would mean
  a TCP port).
- **Tools are the API.** Everything is reachable as a tool. Resources
  (`note://`) are an extra for clients that support them, never the
  only path.
- **Portable tool names**: `^[a-z][a-z0-9_]{0,63}$` (letters, digits,
  underscore), e.g. `vault_search`, `ui_open_note`. Some clients reject
  dots.
- **Plain input schemas**: flat objects, primitive types, `enum` where
  useful; no `anyOf` / `oneOf` / `$ref` / recursive schemas, which some
  clients reject.
- **No long-blocking calls.** Clients time tool calls out (Codex
  defaults to about a minute). Edits return a proposal id at once
  (`proposal_status`), and `agent_inbox_wait` caps at ~30 s.
- **Small tool list.** Some clients cap or degrade with many tools.
  Only tools for the granted tier are listed; the list is refreshed
  with `tools/list_changed` when the tier changes.
- **No reliance on elicitation or sampling.** Consent and review happen
  in opensidian's own GUI, not through the client.
- **Client identity.** The name a client reports on connect (`Codex`,
  `Claude Code`, …) is shown in consent dialogs, the activity feed and
  toasts.

### Push, per harness

- Claude Code with channels: instant push (§6.1).
- Everyone else: `agent_inbox_wait`, or pending items surfaced in
  `workspace_state` on the agent's next turn.
- Further harness-specific push paths can be added later behind the
  same "Send to agent" button, without changing the core.

### Verification

Before each release, a smoke test connects at least Claude Code, Codex
and Gemini CLI to a sample vault and runs one call per tier.
