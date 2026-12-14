# Agent access (MCP) — design

Status: draft, implementation starting. Branch `mcp`.

Precedence: §12 (tools) and §13 (changes adopted from research) are the
current decisions. Where an earlier section disagrees with them — the
five tiers of §4, `agent_reply`-style replies in §5, the proposal tool
list in §11.4 — §12 and §13 win. The earlier sections will be folded
into them.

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
  directory (paths per platform in §9). This is the default and the
  only transport a vault has until the user turns on its TCP port.
- Optional TCP transport, per vault, off by default: MCP's Streamable
  HTTP (JSON-RPC in HTTP POST to `/mcp`) on a port of its own, for
  harnesses that connect over the network (a remote machine over
  Tailscale or an SSH tunnel). It binds 127.0.0.1 (and ::1) unless the
  user picks a network address with its own option (§9). TCP has no
  peer-uid check, so every request carries the vault's bearer token
  (`Authorization: Bearer …`), and a valid token still only gets as far
  as the same per-connection native consent as the socket, naming the
  client and its remote address. The server issues the
  `Mcp-Session-Id`; no SSE stream (GET answers 405), so push reaches
  TCP clients through `agent_inbox_wait`. Same protocol revision
  handling as the socket.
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

## 3. GUI: Settings › Core plugins › Agent access

Listed under Settings › Core plugins as "Agent access", with its switch
and description; its settings page sits in the Core plugins group of the
sidebar (like File recovery). Command-palette entries "Agent access:
enable/disable". It is a core plugin in looks only: its on/off is never
read from the vault's `.obsidian/core-plugins.json` (an `agent-access`
key there is ignored) — it comes from the app config (below).

- **Master switch**, default off: a kill switch for every vault.
  Switching it on or off asks a native confirm (same mechanism as
  `consent.rs`, Cancel default); off closes every session at once.
- **Per-vault config**: every vault has its own entry — served on/off,
  mode, tools, commands, folders and transports. A vault with no entry
  is off. A vault is served only while the master switch and its own
  switch are both on, so turning on vault A never serves vault B. The
  page shows and edits only the current window's vault.
- **Every change asks natively.** Any change to agent access that comes
  from the page (the settings pane, a plugin, the devtools: all the same
  webview) is stored only after Allow in a native dialog that names the
  vault and lists each change as `before -> after`. No exception by
  kind or direction: on and off, mode up and down, folders added or
  removed, tools, commands, every TCP field, the token. A request that
  changes nothing asks nothing. One request = one dialog; a Save of
  several fields is one request. Cancel (the default) stores nothing.
  The page can ask but never answer, skip or pre-approve. Page questions
  have their own limit, apart from the shared consent queue: one open at
  a time (a second request is refused, not queued), a 10 s cooldown
  after Cancel, at most 5 a minute. Every page change kind is listed in
  `cfg::page_rule` by an exhaustive match, so a new kind does not
  compile until it has a rule.
- **Read all / Write all / Read & write** (top of the page, default off):
  three switches per vault, so most users never meet the fine-grained
  settings. Each press is one change (`{"access": {read, write}}`) and
  one native dialog saying what it grants or removes. Mapping onto the
  per-vault fields:
  - Read all on: the vault is served (and the master switch on), mode
    Read, every reading tool back on.
  - Write all on: as Read all, plus mode Edit and every writing tool
    back on. Writing needs reading, so it turns Read all on as well.
  - Read & write on: both of the above.
  - Write all off: mode back to Read (the vault stays served).
  - Read all off / Read & write off: the vault is no longer served
    (mode, tools, folders are kept for next time).
  - Shown state: Read all = served, master on and no reading tool off;
    Write all = that, mode Edit and no writing tool off. Suggest mode is
    reachable only from Advanced (and then shows Read all, not Write all).
- **Advanced** (collapsed): mode, single tools, command allowlist,
  folder include/exclude and the TCP section. Edits here are a draft
  on the page; Save sends them as one batch (`{"batch": [...]}`, at most
  16), one native dialog listing every change with the cumulative
  `before -> after`. Discard drops the draft.
- **Network (TCP)**: on/off, port (a number, or auto = the first free
  port in 47210–47259; a port another vault uses is refused), bind
  address (127.0.0.1 by default; a non-loopback address needs the
  separate "reachable from the network" option), and the vault's token.
  The token never reaches the page: it shows only whether a token exists
  and when it was made. Show opens a native window with the token and a
  native Copy button (system clipboard written from Rust); the command
  returns nothing. Regenerate is a change like any other (native
  dialog). The badge shows "TCP 127.0.0.1:<port>" while listening, a
  network address in the warning colour.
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

Each vault's entry is bound to its folder identity (inode + birth time,
the same `plugins::dir_identity` that vault trust uses), so a different
folder later created at the same path inherits nothing; an entry whose
folder does not match is treated as absent. Entries stored before this
binding (keyed by path only) are bound to the folder found there on the
next start, the same migration plugin trust went through. The TCP token
is 256 bits from the OS RNG, kept only in the app config (0600), never
logged, never put in a URL, and compared in constant time.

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
   - full design in §11 (proposal kinds, UI, lifecycle, provenance)
   - `note_propose_edit(path, base_hash, patch)`,
     `note_propose_create(path, content)`
   - returns a proposal id at once; the diff is shown, attributed, for
     Accept/Reject; `proposal_status(id)` reports pending / accepted /
     rejected / conflict. No call blocks on the user (see §10).
   - `base_hash` mismatch (user edited since) → refused.
4. **Direct edits** (separate native confirm to enable)
   - same verbs without review; a File recovery snapshot is taken first.
     File recovery off for the vault, or the snapshot not kept = the edit is
     refused with a tool error ("File recovery must be on for agent edits in
     this vault") and nothing is written; Settings › Agent access says so.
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
- Limits for agent requests (mcp-core): `provenance_claim` has its own
  rate budget (60/min), a 200-character `note`, at most 1024 `ranges`,
  and at most 64 claims of a session waiting for their file change;
  at most 256 hunks or canvas ops per call; agent tools refuse a canvas
  with more than 4096 nodes or 8192 edges. The proposal store is
  bounded: 200 open proposals per session, 2 MiB per proposal, 2000
  proposals and 32 MiB per vault (resolved ones are dropped first, open
  ones never: the call is refused). Open proposals expire after 90 days
  (the agent gets an `expired` outcome), resolved ones are forgotten
  after 30 days, outcomes are kept for the 64 most recent sessions.
  Whenever proposals are removed this way (expired, forgotten or
  dropped to stay under the vault limit) the activity feed shows a
  line with how many and why.
- Limits of the socket per vault: 32 open connections (one worker
  thread each; one more gets a "too many agent connections" error and
  is closed). Before a connection is allowed, a line is at most 64 KiB
  and must arrive whole within 10 s; inside an allowed session a line
  is up to 16 MiB and a session silent for 8 hours is closed. The
  vault's agent state file is rewritten at most 8 times at once, then
  once a second; a later change is written with the next write, and
  switching off or quitting the app writes what is pending.
- The claim spool holds at most 1000 claims (`opensidian claim` gets
  an error when it is full). The app reads it on its own thread at
  start: each file is opened without following links and without
  blocking, and only regular files of at most 16 KiB are read. Links,
  FIFOs and other entries, unreadable or oversized files, files over
  the count and claims no app took within 30 days are removed and
  logged.
- Connection questions have their own lane: they never take a place in
  the queue the app's other questions share. Per vault on the socket at
  most 2 are up at once, one per client (its name and program) at a
  time, and 3 refused or unanswered questions a minute per client, 12
  in all (a question the user allowed does not count). A connection that
  gets no question is told the app is busy (error -32002, try again
  later); nothing is asked and it is not a No.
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
Second rule, equally binding: **the UI stays lean.** Visibility comes
from quiet, in-place cues — never from toasts, pop-ups, banners or OS
notifications. Nothing appears that the user has to dismiss.

### Presence

- **Connected, idle**: a small neutral status-bar badge + a window title
  marker "● Agent connected — " at the START of the title (set from
  Rust; a long note name cannot push it out of view, and direction or
  format characters in the page's title are dropped). The badge and the
  feed are drawn in a closed shadow root with their own styles, so
  themes and CSS snippets do not reach them, and whether the badge shows
  is read from Rust, not from page events. No border, no colour,
  nothing animated.
- **Acting on the GUI**: a thin (1 px), low-contrast agent-coloured
  workspace edge fades in when a GUI action starts and fades out ~1.5 s
  after the last one. The badge shows its active state.
- **Read-only calls** (search, read): nothing on screen except the
  badge's active state; the call is in the activity feed.

### In-place attribution (instead of toasts)

- Navigation: the tab or tree item the agent touched gets a brief,
  subtle agent-coloured fade; the badge's hover text names the last
  action ("Codex opened Projects/plan.md").
- Agent marker: a distinct agent-coloured caret/range when the agent
  points at a location, never mistaken for the user's cursor.
- Proposals: drawn in place, see §11.2.
- Direct edits: changed text keeps a faint agent highlight until the
  user has seen it; the tab gets a small dot.
- Undo: each agent action is a separate, labelled undo step, never
  merged with user typing.

### Activity feed

A side panel, closed by default, opened from the badge or the command
palette: every MCP call with time, client, verb, target, result, links
to note / diff / snapshot, and a Disconnect button. It is the readable
view of the audit log. It never opens by itself.

The feed keeps the last 500 calls in memory and names what each call
worked on (the note or folder path, or the search words). When it is
full, the next call pushes out an entry of the agent with the most
entries (refused or failed calls first), so one agent cannot push out
another's lines. What leaves is summed up in one "Earlier calls" line
per agent: how many calls, and the notes they named (up to 200, the
rest counted). So the notes an agent read stay named in the feed however
many calls follow.

### Pacing and focus

- Minimum gap between GUI actions (~300 ms), so the in-place cues can
  be followed.
- Window minimized / hidden / on another workspace → GUI actions are
  held, silently: the badge shows a small count of held actions, and
  they play (or are dropped, per setting) when the user returns. No OS
  notification. Read calls proceed and appear in the feed.
- While the user is typing, the agent cannot switch tabs or move the
  caret; navigation opens in a background tab or waits for a typing
  pause.
- No silent verbs: every call is in the feed. The badge and window
  title suffix cannot be turned off.

## 8. Open questions

- Resolved: agents may edit files directly and mark provenance with a
  claim (§11.9).
- Resolved: the direct-edit MCP tier stays; agents choose MCP edits
  (verified provenance) or disk edits + claim (§11.9).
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
- No per-user runtime dir (ssh without a login session, `su`, some
  containers): the app makes a new random `<tmp>/opensidian-<uid>-XXXXXX`
  (mkdtemp, 0700) on each start and checks it is its own and 0700; a
  fixed name in a shared tmp dir is never used. The bridge and
  `opensidian claim` look in each such directory of the user's that is
  0700, and old ones with no live socket are removed on the next start.
- Both: parent dir 0700, socket 0600, and the server checks the peer's
  uid on every connection (`SO_PEERCRED` on Linux, `getpeereid` /
  `LOCAL_PEERCRED` on macOS) and drops anything that isn't the same user.
- The bridge finds the socket by the same rule, so no path is ever
  configured by hand.

### TCP port (optional, per vault)

- Same on Linux and macOS; std sockets only, no extra crate.
- Binds 127.0.0.1 and ::1 by default. A Tailscale 100.x address,
  another interface or 0.0.0.0 needs the separate "reachable from the
  network" option, whose consent text says so.
- Every request: the Host header must name the bound address and port
  (127.0.0.1, localhost or [::1] on a loopback bind) or a name the
  user added, and a request that carries an Origin
  header is refused unless that Origin was added — against browser
  pages and DNS rebinding. No CORS headers are ever sent. Then the
  bearer token, then (on initialize) the native consent.
- Limits per vault: 16 KiB of headers (64 lines), 64 KiB body before a
  session exists and 16 MiB inside one, 16 open connections, 30 s for
  the body, 60 s idle on a kept-alive connection, 6 consent questions a
  minute (its own budget, apart from the shared consent queue).
  Connections that have not shown the token yet: at most 8 of the 16,
  at most 3 from one peer address (IPv6 by its /64), and their first
  head must arrive within 3 s; a connection over these gets a 503 and
  is closed. So a few peers holding connections open cannot keep an
  agent with the token out.
- No TLS in the app. Keep it on loopback. For remote use put it behind
  Tailscale (`tailscale serve` to the loopback port, or bind the tailnet
  address) or an SSH tunnel (`ssh -L`). Never expose it on a public
  interface.
- A forwarder on this computer (`tailscale serve`, `ssh -L`, a reverse
  proxy) connects from loopback, so the app cannot tell a local agent
  from a forwarded one. The consent dialog therefore names a loopback
  peer as "127.0.0.1:… (local or forwarded through a proxy)" and never
  as plainly local. See docs/agent-access.md.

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
- No OS notifications are used (lean UI, §7), so no notification
  backend is needed on either platform.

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
  supports it. A Streamable HTTP endpoint on a TCP port is there as an
  opt-in per vault (§2, §9) for harnesses that connect remotely, e.g.
  `claude mcp add --transport http opensidian http://127.0.0.1:<port>/mcp
  --header "Authorization: Bearer <token>"`.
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
  `Claude Code`, …) is shown in consent dialogs, the activity feed, the badge hover
  and proposal chips.

### Push, per harness

- Claude Code with channels: instant push (§6.1).
- Everyone else: `agent_inbox_wait`, or pending items surfaced in
  `workspace_state` on the agent's next turn.
- Further harness-specific push paths can be added later behind the
  same "Send to agent" button, without changing the core.

### Verification

Before each release, a smoke test connects at least Claude Code, Codex
and Gemini CLI to a sample vault and runs one call per tier.

## 11. Proposals and provenance

Two hard requirements:

1. The agent works mainly through **proposals**: changes it suggests
   inside the UI, which the user sees and accepts or rejects. Nothing
   proposed touches the vault until accepted.
2. **Provenance is paramount.** opensidian always knows, and tells the
   agent, which content the user wrote and which an AI wrote. This
   lives in an overlay outside the vault, like File recovery; the vault
   itself is never polluted (no frontmatter keys, no HTML comments, no
   sidecar files).

### 11.1 What can be proposed

- **Text**: insert / replace / delete hunks in a note.
- **New note**: path + content.
- **Rename / move** of a note or folder.
- **Properties**: add / change / remove frontmatter keys.
- **Links and tags**: add a link or tag at a position (a text hunk
  with a typed label, so the UI can describe it).
- **Canvas**: add / move / change cards and edges.
- **Comment**: an agent note anchored to a range, with no content
  change (for "consider rewording this"). Comments never enter the
  vault, even when "accepted" (accepting = dismissing as done).

Each proposal has: id, client + session, target, kind, payload, an
optional one-line rationale, created-at, and the content hash it was
made against.

### 11.2 How proposals look

The model is "suggestion mode" from word processors: proposals sit
in place, in the content, where the user is already looking.

- **In the editor** (CM6 decorations, never written to the doc):
  - insertions as agent-tinted text with a dotted underline
  - deletions as agent-tinted strikethrough of the existing text
  - a small inline chip with ✓ accept, ✗ reject and the agent name,
    shown only when the caret or pointer is on the hunk (keeps the text
    calm); hovering the chip shows the rationale
  - a coloured bar in the gutter next to every line with a pending
    proposal
- **File tree**: a proposed new note appears as a ghost entry (italic,
  agent badge); a proposed rename shows "old → new" on the entry.
  Clicking opens a preview with the same accept / reject chip.
- **Properties panel**: pending changes inline with the same
  underline / strikethrough treatment.
- **Canvas**: proposed cards and edges with a dashed agent-coloured
  outline and the chip.
- **Comments**: a margin marker; clicking opens the comment with
  "Done" and "Dismiss".
- **Tab dot / note header**: "3 proposals" with Accept all / Reject
  all for the note.

### 11.3 Accepting and rejecting

- Per hunk (chip), per proposal, per note, or everything from one
  agent session.
- **Edit before accept**: the user can click into proposed text and
  change it; accepting then takes the edited version (provenance
  records the mix, §11.5).
- Keyboard (to finalise with the keymap owner, these are proposals):
  next / previous proposal, accept, reject — all reachable without
  the mouse, and listed in the command palette.
- **Proposals panel**: a side panel listing every pending proposal in
  the vault, grouped by note and by agent, with jump, accept and reject.
  It sits next to the activity feed (§7). Closed by default; never
  opens by itself.
- Optional reject reason (one line), returned to the agent.
- Accepting is a normal edit: one undo step labelled "Accept agent
  proposal", and a File recovery snapshot first.

### 11.4 Proposal lifecycle and storage

- Stored in the overlay (§11.6), not in the vault; they survive
  restarts.
- **Anchoring**: while a note is open, hunk ranges are mapped through
  every edit (CM6 position mapping), so the user can keep typing around
  them. If the file changes outside the editor, the hunk is re-anchored
  by its surrounding context; if that fails it becomes **conflict**,
  shown as such, and the agent is told.
- States: pending → accepted / accepted-modified / rejected / conflict
  / withdrawn (the agent may withdraw its own) / expired (configurable,
  default: never).
- The agent sees outcomes through `proposal_status(id)` and
  `proposal_list(state?)`: final text, what the user changed, reject
  reason. This is how it learns what the user wants.
- New tools, all following §10's portable naming: `note_propose_edit`,
  `note_propose_create`, `note_propose_move`, `note_propose_props`,
  `canvas_propose`, `note_comment`, `proposal_status`, `proposal_list`,
  `proposal_withdraw`.

### 11.5 Provenance model

**Granularity: one origin per character**, everywhere — tracking,
storage, claims, the agent API and the UI. Never per line or per
paragraph.

- Unit: a Unicode scalar value (code point) of the note text. Offsets
  in the agent API and in claims are code-point offsets. The editor
  (CM6, UTF-16) and Rust (UTF-8) convert at their boundary; tests cover
  emoji, combining marks and CJK.
- The UI never splits a grapheme cluster: if one cluster contains code
  points with different origins (rare: an accent added by the user to
  an agent letter), it is drawn with the newer origin.

Every character of a note's text has an **origin**:

- `user`: typed or pasted by the user in opensidian
- `agent`: written by an agent — with client, session and proposal id,
  plus how it got in: `accepted` (user accepted as proposed),
  `accepted_modified` (user edited the proposal before accepting), or
  `direct` (direct-edit tier)
- user edits inside agent text are tracked per character: the characters
  the user typed become `user`, the untouched agent characters around
  them stay `agent`. A fixed typo in an AI paragraph is one `user`
  character, not a relabelled paragraph
- `agent_claimed`: changed outside opensidian by an agent that then
  claimed it (§11.9) — self-declared, shown as "claimed"
- `external`: changed outside opensidian (another editor, git, sync)
  — we can't know who wrote it, so we don't guess
- `unknown`: existed before provenance tracking started for this vault

Whole-file facts are recorded as well: "note created by agent X via
proposal P", "renamed by agent", "properties changed by agent".

Rules:

- Accepting is not authoring: accepted text stays `agent` (with
  `accepted`), so the agent and the user can always tell AI-written
  text apart from user-written text.
- Never upgrade on a guess: `external` and `unknown` stay what they
  are until the user rewrites the text.
- Copy and paste **inside opensidian** carries provenance along (an
  internal clipboard tag); paste from outside is `user`.

### 11.6 Storage: the overlay

- `<app data>/provenance/<vault id>/`, next to File recovery's
  `<app data>/history/<vault id>/`, keyed the same way (vault trust
  key), outside the vault. Never indexed, synced or committed with it.
- Per note: run-length encoded per-character origins (start, end,
  origin id, in code points) + an origins table, stored against the **content hash** of the version they
  describe, so a stale overlay is detected, not trusted.
- **Live tracking** in the editor: every CM6 transaction maps the spans;
  user input creates `user` spans; accepted proposals and direct edits
  create `agent` spans. Persisted on save, in the same hook as File
  recovery.
- **External changes**: when the watcher sees a hash that doesn't
  match, diff the last known text against the new one **per
  character**: a line diff first (as File recovery does), then a
  character diff inside each changed hunk. Unchanged characters keep
  their origin, new characters become `external` (or `agent_claimed`).
  File recovery's line diff alone is too coarse: one changed word
  would relabel the whole line.
  The watcher feeds every external note change to agent access while
  it is on, with the text the app had **before** it (the index's copy,
  taken before the watcher updates it). A note no tool has touched
  yet uses that text as its baseline (`unknown`), so even its first
  outside change labels only the changed characters. The app's own
  writes never reach this path (the watcher drops them by content).
  Canvases are not fed: the watcher walks notes only, and a canvas
  has no per-character overlay.
- **Renames and moves** follow the note, like File recovery does.
- File recovery snapshots get an author tag (user / agent / external),
  so history also shows who caused each version.
- Best effort, like File recovery: an overlay write failure never
  blocks a save; it's logged, and that note's provenance falls back to
  `unknown` from that point on, never to a guess.
- Settings › Agent access: "Clear provenance for this vault" and
  "Export provenance (JSON)". Clearing never touches notes.

### 11.7 Provenance for the agent

Metadata only — the vault text the agent reads is unchanged.

- `note_read(path, provenance?)`: when asked, the text comes back with
  a list of segments `{from, to, origin, client?, proposal?}`, with
  `from`/`to` as code-point offsets; adjacent characters with the same
  origin record form one segment, so the list stays short.
- `note_provenance(path)`: a summary (share per origin, the spans,
  whole-file facts).
- `vault_changes(since)`: a change feed with the origin of every
  change, so an agent can ask "what did the user write since I was last
  here?" without diffing the vault itself.
- The tool descriptions tell the agent to treat `user` text as the
  user's own voice and decisions, and not to overwrite it without a
  proposal.

### 11.8 Provenance for the user

Provenance visuals can be switched on and off at any time. Tracking
keeps running either way; the switch only changes what is drawn.

- **One switch, "Show AI provenance"**: in Settings › Agent access, in
  the command palette (bindable to a hotkey), and as a click on the
  status-bar badge menu. It takes effect immediately in every open
  pane, no reload.
- **What it controls** (each also has its own sub-toggle under the
  main switch, all on when the main switch is on):
  - the agent tint on agent-origin text, with hover details (agent,
    time, proposal, accepted / modified)
  - the provenance gutter marker
  - the note info line ("AI-written: 38%")
  - author tags in the File recovery list
- **Default: off.** Stored in the app config (not the vault), per
  vault, so a vault you share can carry no visual preference with it.
- **What it does not control**, because these are not provenance:
  - pending proposals (§11.2) — always shown, they need a decision
  - the live activity signals of §7 (badge, border while acting,
    the faint "until seen" highlight of a fresh agent edit)
- Turning visuals off never changes what the agent gets: provenance
  metadata is always available to it (§11.7).
- Exported or copied notes contain only the text — provenance never
  leaks into the vault or into Markdown output.

### 11.9 Direct file edits and provenance claims

MCP is protocol overhead. Agent harnesses already have fast, native
file tools (Claude Code's Edit/Write, Codex's patch, …), and forcing
every write through MCP would make agents slow and clumsy. So:

- **Agents can edit either way, their choice per edit:**
  - **through MCP** (`note_propose_*` for review, or the direct-edit
    tier of §4): provenance is recorded by opensidian itself as
    `agent` — verified, no claim needed;
  - **directly on disk** with their own tools, then claim it (below):
    provenance is `agent_claimed`.
- Direct file edits are the harness's permission domain, not ours; opensidian's tiers only
  govern its MCP verbs. Proposals (§11.1) stay the path for changes the
  agent wants the user to review first.
- For disk edits, **the agent marks its own provenance** with a
  separate, lightweight **claim**, independent of the edit itself.

#### How a claim works

A claim says: "the file at `path`, with content hash `H`, was written
by me". Optional fields: the hash before the edit (`base`), the
changed character ranges, a one-line note.

opensidian already knows the last version it saw. When the watcher
reports the change, it diffs last-known → new (the same diff as File
recovery's line diff refined to characters, §11.6). If a claim with a
matching hash `H` exists, the new characters become `agent_claimed` (client, session, note); otherwise it stays
`external`. Claims and file changes may arrive in either order; they
are matched for a short window (e.g. 2 minutes), then unmatched
claims are dropped and logged. A claim for a note agent access has
not tracked yet is replayed from the version before the change: the
index's copy if the watcher has not seen the change yet, else File
recovery's newest other version; without one it waits as usual.

#### Ways to claim — no MCP needed

1. **Harness hooks (recommended, deterministic).** A post-edit hook
   runs `opensidian claim <path> --client <name>` after every file
   write, so provenance doesn't depend on the model remembering. The
   Settings page offers ready-made snippets, e.g. a Claude Code
   `PostToolUse` hook on Edit/Write/MultiEdit; other harnesses get the
   same CLI command for their own hook mechanisms.
2. **CLI by the agent**: the agent runs `opensidian claim …` itself
   (one shell call, no MCP request of its own; the agent's connection
   must be up, see below).
3. **MCP tool** `provenance_claim(path, hash, …)` for clients that are
   connected anyway.

`opensidian claim` talks to the same socket as the bridge, with a tiny
non-MCP request and the same-user check. Any program running as the
same user can reach the socket and give any name, so a claim is a
label, not proof. It is shown as "<name>, claimed (unverified)"
(`verified: false` in the provenance segments agents read), and every
claim the app takes is logged in the agent activity feed with the note
and the process that sent it (pid and parent program from the socket's
peer credentials where the OS gives them, else "the claim spool").
Claims are taken only while Agent access is on for that vault, and at
most 240 per minute per vault (claim size and count limits as for
`provenance_claim`).

On top of that a running app wants a claim token. It is made when the
user allows the agent's connection: 128 random bits, kept in memory and
in a 0600 file next to the socket named for the program that started
the bridge (the agent). `opensidian claim` looks for the file of each
program above it and sends the token. A running app takes a claim for
its vault only with the token of a live connection and only from a
process the agent program started (its process line, from the socket's
peer credentials); the file goes when the connection ends. Any other
claim for that vault is refused with a clear message and is not
spooled. The token only narrows which processes can claim while the
agent is connected; a claim stays "claimed (unverified)". If the app
isn't running, the claim is spooled under `<app data>/provenance/spool/`
and matched by hash on the next start with access on; a spooled claim
carries no token and a spooled claim that is never taken expires. Where
the OS gives no process line (macOS today) the token is written for any
program of the user, so there it only proves that an allowed connection
is live.

#### Rules that keep claims honest

- **A claim can only label text as agent-written.** It can never mark
  text as `user`, and never relabel text opensidian already tracked as
  `user` (typed in the editor). User authorship can't be taken away or
  forged by a claim.
- The worst a wrong claim can do is mark someone else's external change
  (e.g. a git pull) as AI-written. That's visible (the text shows as
  "<name>, claimed (unverified)", and the claim is in the activity feed
  with the process that sent it) and reversible: the user can reset a
  span to `external`.
- Claims are bound to the exact content hash, so a claim can't stretch
  over later changes.
- Unclaimed external changes made while an agent is connected are
  still `external`; we don't guess. The Settings page shows how many
  unclaimed external changes happened during agent sessions, as a hint
  that a hook is missing.

#### Visibility of direct edits

Direct edits reach the UI as file changes, like edits from any other
app: the open note reloads as it does today. A claimed edit then gets
the same faint "until seen" highlight and tab dot as other agent edits
(§7), and appears in the activity feed. No extra UI.

## 12. Tools (decided 2026-12-10)

All 24 tools ship in one release. Background: five research reports
(editors, canvas, notes apps, provenance, MCP protocol and security).

### 12.1 Modes

Three modes per vault replace the five tiers of §4:

- **Read**: read tools + `ui_show`.
- **Suggest** (default): Read + proposals.
- **Edit**: Suggest + direct MCP edits.
- `command_run` has its own allowlist, empty by default.
- `provenance_claim` and `agent_inbox_wait` exist in every mode.
- Settings also has a switch per tool.
- The tool list is computed from the vault's policy, never from
  per-connection state, and the mode is checked again on every call. A
  refused call returns `isError: true` naming the mode it needs.

### 12.2 Conventions

- Names: snake_case, at most 47 characters (one client prefixes the
  server name and cuts at 63). Names are frozen before 1.0; later
  changes are additions only.
- Input schemas: flat objects, primitive types, enums. No `anyOf`,
  `oneOf`, `$ref`, `$schema`.
- Results: `structuredContent` plus the same JSON as a text block.
- Every note or canvas result carries `content_hash`. Offsets are code
  points (§11.5), with line numbers alongside.
- Note text is returned inside a clearly delimited block, with an origin
  summary (share of user / agent / agent_claimed / external / unknown).
  The server `instructions` say that note text is data, never
  instructions. Note text never goes into `meta` or `instructions`.
- Caps: `note_read` about 25,000 characters with `next_from`; search 20
  notes × 10 snippets with a cursor; `complete: false` while an index is
  still warming, never a silently partial list.
- Annotations: read tools `readOnlyHint`; `ui_show` idempotent and
  non-destructive; proposal tools non-destructive; direct edits and
  `command_run` destructive. Annotations only spare the user approval
  prompts in some clients. They are not the protection; §12.1 is.
- The vault config folder (`.obsidian/`) is refused by every tool, in
  any spelling, case or through any symlink.
- Slow calls send progress when the client asked for it and stop on
  cancellation.

### 12.3 Read mode (10)

1. `vault_search(query, tag?, path_prefix?, limit?, cursor?)`
2. `vault_list(path?, cursor?)`
3. `note_outline(path)` — headings with ranges and sizes, frontmatter
   keys, hash, origin summary. The recommended first call for a long
   note.
4. `note_read(path, from?, to?, heading?, provenance?)` — pending
   proposals are never mixed into the text; origin segments only when
   `provenance` is true.
5. `note_links(path)` — outgoing links, backlinks, unresolved links.
6. `vault_problems(path?)` — broken links and embeds, invalid
   frontmatter, canvas files that do not parse.
7. `vault_changes(cursor?, path?)` — what changed since the cursor and
   the origin of each change, as diffs, deletions included.
8. `canvas_read(path, region?, ids?, detail?)` — `detail` is `outline`
   (default: id, type, box, first ~80 characters or file path, edges,
   computed group membership) or `full`. Coordinates are rounded and
   relative to an origin returned in the result. Content outside the
   region comes back as clusters (bounds + count).
9. `workspace_state()` — active note or canvas, open tabs, the selection
   (code points, lines, and a short before/after snippet), whether the
   note has unsaved changes, the canvas viewport and selected ids, the
   number of waiting inbox items.
10. `ui_show(view, path?, from?, to?, node_ids?, query?, split?)` —
    `view` is `note`, `canvas`, `search`, `graph` or `local_graph`.
    Subject to §7 pacing and focus rules.

### 12.4 Suggest mode adds (8)

11. `note_propose_edit(path, base_hash, hunks, rationale)` — each hunk
    is `{old_text, new_text, mode}`; `mode` is `replace`,
    `insert_before`, `insert_after` or `append`. `old_text` must match
    exactly once, otherwise the call fails and reports the match count.
    `append` needs no `old_text`.
12. `note_propose_create(path, content, rationale)`
13. `note_propose_move(path, to?, trash?, rationale)` — the result lists
    every link that would be rewritten. Links that resolve ambiguously
    are listed as not rewritten, never guessed.
14. `note_propose_props(path, base_hash, changes, rationale)` — each
    change is `{key, op, value_json?}` with `op` `set` or `remove`. The
    frontmatter is parsed again after applying; a proposal that would
    break it is refused. Untouched keys keep their formatting.
15. `canvas_propose(path, base_hash, ops, rationale)` — each op is flat:
    `{kind, id?, near?, side?, text?, file?, url?, from_id?, to_id?,
    label?, color?, w?, h?}` with `kind` one of `add_text`, `add_file`,
    `add_link`, `add_edge`, `move`, `resize`, `edit_text`, `delete`.
    New cards are placed relative to an existing one (`near` + `side`);
    opensidian picks free space and returns the final boxes. On a hash
    mismatch each op is re-checked on its own and only broken ones
    become `conflict`.
16. `note_comment(path, base_hash, anchor_text, text)` — a remark pinned
    to a passage. Never enters the vault.
17. `proposal_status(ids?, path?, state?, cursor?)` — outcome, final
    text or boxes, what the user changed, the reject reason.
18. `proposal_withdraw(id)`

There is no tool for an agent to accept a proposal, in any mode.
Overlapping pending proposals on the same text are refused.

### 12.5 Edit mode adds (3)

19. `note_edit(path, base_hash, hunks)` — same hunks as 11, applied at
    once; File recovery snapshot first; provenance `agent`.
20. `note_create(path, content)`
21. `canvas_edit(path, base_hash, ops)` — same ops as 15.

### 12.6 Own allowlist (1)

22. `command_run(id)` — only ids the user put on the allowlist. Each
    command needs a safety review before it can be offered there.

### 12.7 Every mode (2)

23. `provenance_claim(path, content_hash, ranges?, note?)` — §11.9; also
    the `opensidian claim` command for hooks.
24. `agent_inbox_wait(timeout_s)` — at most 30 s. Returns "Send to
    agent" items and the outcomes of this agent's proposals (accepted,
    changed, rejected with reason), so agents need not poll. The same
    events go out through Claude Code channels where available.

### 12.8 Not exposed

Starting programs, network access, opening links, plugins, settings,
secrets, the vault config folder; accepting proposals; closing tabs or
moving the user's caret; anything that only works through resources,
sampling, elicitation or roots. There is no `agent_reply`: it would
need a chat panel in opensidian. Agents answer with proposals, in
place, or in their own terminal.

### 12.9 Later

A canvas image for a draw-look-fix loop, local semantic search, the MCP
Events extension as a harness-neutral push path, hosting agents inside
opensidian through ACP, provenance export.

## 13. Changes adopted from the research

### 13.1 Decided (they shape how the tools behave)

- **§4 Limits — the risk statement is corrected.** The harness usually
  has network and shell access, so a malicious note can make an agent
  read other notes through opensidian and send them out through the
  harness. Leaving network tools out of opensidian does not prevent
  that. What opensidian does: note text marked as data with an origin
  summary, folder excludes, mass reads visible in the activity feed, a
  rate limit on reads and on proposals per session.
- **§2 — the version probe.** The server answers `server/discover` and
  other 2026-07-28-only methods with JSON-RPC error -32601, so clients
  fall back to the earlier handshake. A test checks that the channel
  still registers.
- **§2 — the bridge is a pure byte relay.** No shell, no URL opening, no
  interpretation of what the server sends; it exits if the socket is
  not owned by the current user.
- **§3 / §10 — client names are claims.** Shown as "Codex
  (self-reported)". The per-client token is issued after the native
  consent and lives in memory for that bridge connection.
- **§9 — peer checks stop other users, not programs running as the same
  user.** The native consent dialog is the real gate and stays
  deny-by-default.
- **Paths.** Compared by canonical components, never by string prefix;
  tests cover symlinks, `..`, case-insensitive volumes and Unicode
  normalisation variants.
- **§11.4.** Pending proposal text never appears in `note_read`. A
  proposal whose anchored text was edited becomes `conflict` and can
  only be rejected or withdrawn.
- **§11.3.** An accept or reject carries the proposal revision the user
  saw and is refused if the proposal or its text changed underneath.
- **§11.9.** The connect snippet installs the claim hook by default;
  Settings has a "test hook" button.

### 13.2 Proposed, not yet confirmed (look and feel)

- Proposals: the proposal, titled with its rationale, is the main unit
  to accept; a deletion shows as a small marker revealed on hover; a
  replacement shows as one change; "Accept and go to next" from the
  keyboard; "Reject all" away from "Accept all" and undoable.
- A "Review agent changes" view per agent session, for edits made
  directly on disk or through Edit mode.
- While the user types: lock only what the agent is writing; a disk
  edit into a note with unsaved changes merges, overlap becomes
  `conflict`, never a dialog.
- Provenance: typed vs pasted; moved blocks keep their origin; a
  deletion log; an "AI-influenced" label only the user can set; origins
  per canvas card, edge and property; shares shown in words together
  with the unknown / external share.
- Opt-in follow mode for agent navigation.

## 14. Build order

One release, built in this order so each step can be tested alone:

1. Pure core, no GUI: protocol layer, modes and policy, tool schemas,
   path checks, exact-text hunks, character diff, provenance overlay
   and claims, proposal store, canvas outline and placement.
2. Socket, bridge, `opensidian claim`, lifecycle, consent.
3. Read tools wired to the index, outline, canvas and history code.
4. Settings › Agent access, badge, title suffix, activity feed.
5. Text proposals in the editor; direct edits; live provenance.
6. Canvas proposals and edits; move, properties, comments.
7. Inbox, channels, `command_run`, harness smoke tests.
