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
   - full design in §11 (proposal kinds, UI, lifecycle, provenance)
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
Second rule, equally binding: **the UI stays lean.** Visibility comes
from quiet, in-place cues — never from toasts, pop-ups, banners or OS
notifications. Nothing appears that the user has to dismiss.

### Presence

- **Connected, idle**: a small neutral status-bar badge + window title
  suffix "— agent connected" (set from Rust, so plugin CSS can't hide
  it). No border, no colour, nothing animated.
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
claims are dropped and logged.

#### Ways to claim — no MCP needed

1. **Harness hooks (recommended, deterministic).** A post-edit hook
   runs `opensidian claim <path> --client <name>` after every file
   write, so provenance doesn't depend on the model remembering. The
   Settings page offers ready-made snippets, e.g. a Claude Code
   `PostToolUse` hook on Edit/Write/MultiEdit; other harnesses get the
   same CLI command for their own hook mechanisms.
2. **CLI by the agent**: the agent runs `opensidian claim …` itself
   (one shell call, no MCP session).
3. **MCP tool** `provenance_claim(path, hash, …)` for clients that are
   connected anyway.

`opensidian claim` talks to the same socket as the bridge, with a tiny
non-MCP request, same-user check and client token. If the app isn't
running, the claim is spooled under `<app data>/provenance/spool/`
and matched by hash on the next start.

#### Rules that keep claims honest

- **A claim can only label text as agent-written.** It can never mark
  text as `user`, and never relabel text opensidian already tracked as
  `user` (typed in the editor). User authorship can't be taken away or
  forged by a claim.
- The worst a wrong claim can do is mark someone else's external change
  (e.g. a git pull) as AI-written. That's visible ("claimed by X" on
  hover) and reversible: the user can reset a span to `external`.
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
