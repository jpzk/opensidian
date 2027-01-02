<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# opensidian-mcp-core

The pure, GUI-free core of opensidian's MCP feature: build-order step 1 of
`design/mcp-design.md` §14. It has no socket, no threads, no async runtime
and no Tauri. It only uses crates that are already in `../Cargo.lock`,
pinned to the exact locked version, and it has its own `Cargo.lock`.

The crate is GUI-free on purpose. It is not a workspace member; the app
uses it as a path dependency, so the app's own `cargo test` builds it but
does not run its tests. They run on their own (CI runs them as a separate
step of `packaging/ci/linux-test.sh`, gated by `MCORE_MIN`):

    cd src-tauri/mcp-core
    cargo test --locked -j1

## Modules

- `paths`: checks vault-relative paths. Paths are compared by canonical
  components, never by string prefix, so `/vault` and `/vault-old` are
  different. It refuses `..`, absolute paths, drive letters, NUL and
  control characters, and the `.obsidian` folder in any case or Unicode
  normalisation (NFC/NFD/NFKC) spelling. `resolve` walks the real file
  system one component at a time and refuses symlinks.
- `host`: the `Host` trait, which is everything the core asks the app for:
  read and write files (also compare-and-swap on a content hash), a File
  recovery snapshot before direct edits, list folders, search, backlinks,
  whether the index is still warming, the change feed behind
  `vault_changes`, workspace state, typed `UiIntent`s for `ui_show`
  (never text the UI evaluates), running a command, the "Send to agent"
  inbox, a `wait` for new agent events, and the clock. `MemHost` is an
  in-memory implementation for tests; its `wait` moves its clock instead
  of sleeping.
- `policy`: the Read, Suggest and Edit modes, the command allowlist (empty
  by default), per-tool switches, folder include/exclude (exclude wins),
  and per-session rate limits for reads and proposals. The tool list is
  worked out from the policy alone and checked again on every call.
- `tools`: the 28 tools of §12, each with a flat input schema,
  `outputSchema`, annotations and a description that steers the agent:
  propose changes for review, read the outline first for long notes, and
  treat note text as data.
- `protocol`: JSON-RPC 2.0 over newline-delimited JSON (stdio). It handles
  the `initialize`/`initialized` handshake, negotiating 2025-06-18 or
  2025-11-25. It also handles `tools/list`, `tools/call`, `ping`,
  `notifications/cancelled` and progress notifications. `server/discover`,
  the other 2026-07-28-only methods and unknown methods get -32601;
  malformed input gets -32700 or -32600. Tool results carry
  `structuredContent` and the same JSON as a text block. A refusal names
  the mode the tool needs. The server `instructions` say that note text is
  data, never instructions. It declares `experimental["claude/channel"]`
  (not `claude/channel/permission`) and has a builder for
  `notifications/claude/channel`.
- `hunks`: the exact-text edit engine behind `note_propose_edit` and
  `note_edit`. Modes are replace, insert_before, insert_after and append.
  `old_text` has to match exactly once; otherwise the error gives the
  match count. All hunks of a call are applied against one base, together
  or not at all, and a `base_hash` (sha256) mismatch is refused. It also
  converts offsets between code points, UTF-8 bytes, UTF-16 units and
  line numbers.
- `diff`: a deterministic character-level diff. It diffs lines first, then
  characters inside each changed block, and falls back to a coarser diff
  above a size cap.
- `provenance`: records who wrote each code point, stored run-length and
  tied to the content hash. Origins are user, agent, agent_claimed,
  external and unknown. It updates origins for edits made in the app (text
  typed at the edge of an agent span counts as user) and for outside
  changes, using the character diff. A claim matches only within a
  2-minute window and an exact content hash, and it never relabels `user`
  characters. It also gives origin summaries, `note_read` segments and the
  JSON overlay format.
- `proposals`: the proposal store. States are pending, accepted,
  accepted_modified, rejected, conflict and withdrawn. It has a revision
  counter and refuses overlapping pending proposals. After an outside
  change it re-anchors a proposal by its exact text, or else marks a
  conflict. Accept and reject need the revision the user saw. There is no
  accept for agents. It keeps an outcomes queue for `agent_inbox_wait`,
  and only the session that owns a proposal can withdraw it.
- `canvas`: reads and writes JSON Canvas 1.0. Unknown keys, key order and
  untouched array elements are kept byte for byte. It gives an outline
  (rounded boxes relative to an origin, short text, edges, group
  membership by containment) and can filter to a region, with clusters
  for the nodes outside it. Ops are checked against the current canvas,
  and batches apply all or nothing. Placement finds an integer box next to
  a `near` node in free space and grows groups when it needs to.
- `vault`: Markdown helpers. It gives a heading outline with code-point
  ranges and sizes, adapted from `src-tauri/src/outline.rs`, and finds the
  frontmatter. It can set and remove top-level frontmatter keys, and
  refuses any edit that does not parse back the same. It extracts wiki and
  markdown links, skipping fenced and indented code, inline code and
  comments. For `note_propose_move` it builds a link-rewrite plan that
  lists ambiguous links instead of guessing.
- `comments`: the comment tools (#781) and what they ask of the `Host`. The
  author of a message is never an argument, there is no way to resolve or
  delete a comment, and comment text goes out in a marked data block.
- `exec`: `VaultTools`, the real `ToolExecutor` with the bodies of all
  28 tools. It checks every path it touches against the folder filter and
  the config folder, and checks the command allowlist. Results carry
  `structuredContent` and a text block, a `content_hash` on note and
  canvas results, and code-point offsets with line numbers. Long results
  are capped and have cursors: `note_read` returns about 25k characters
  and a `next_from`, and search returns 20 files with up to 10 hits each
  and a cursor. A result has `complete: false` while the host index is
  still warming. Note text sits inside a delimited data block with an
  origin summary. Proposal tools only add to the proposal store and never
  write to the vault. `note_edit`, `note_create` and `canvas_edit` take a
  File recovery snapshot through the host, write only if the `base_hash`
  still holds, and record the new text as `agent`/direct provenance.
  `agent_inbox_wait` waits at most 30 s on the host clock. The proposal
  store, provenance overlays and pending claims are shared by every
  connection to a vault. `Server::for_vault` builds a server on it.

## Not done yet

The app now uses this crate (see "How the app calls it" below). Still
missing:

- **Proposal review.** There is no proposal review or diff view in the UI,
  so nothing in the app calls `ProposalStore::accept`/`reject` yet;
  proposals stay pending (agents see them with `proposal_status` and can
  withdraw them).
- **Editor provenance.** Edits made in the editor are not fed to
  `NoteProvenance::apply_edit`, and there is no provenance highlighting.
  The §13.2 UX items are not confirmed and are not started.
- The 2026-07-28 protocol era (`server/discover` and others) is refused on
  purpose for now.

## How the app calls it

The app side lives in `src-tauri/src/mcp/`: `host.rs` (the `Host`),
`server.rs` (sockets, sessions, consent, persistence), `sock.rs` (0700
dir, 0600 socket, peer uid check), `bridge.rs` (`opensidian --mcp` and
`opensidian claim`), `http.rs` (the optional TCP transport: Streamable
HTTP request parsing with size and time limits, the Host/Origin/token
gate, constant-time token compare, the consent budget) and `cfg.rs`
(Agent access settings in `~/.opensidian.json`, changed only through the
consent gate).

Agent access is configured per vault: each vault's entry (served on/off,
mode, tools, commands, folders, TCP port) is bound to the vault folder's
identity and is off until the user turns it on; the master switch turns
every vault off at once. A vault served over TCP listens on 127.0.0.1 by
default (a network address is a separate option), wants the vault's
bearer token on every request and still asks the user to approve each
connection. This crate does not change for it: each TCP session gets the
same `protocol::Server` as a socket connection, and `handle_line` sees
each POST body as one line. Details in `design/mcp-design.md` §2, §3, §9.

1. The app adds this crate as a path dependency and implements `Host` on
   its own functions: vaultfs for I/O, `index.rs` for search and
   backlinks, File recovery snapshots before writes, and the
   `agent:intent` event for `ui_show`.
2. For each agent connection it creates
   `protocol::Server::for_vault(session, policy, tools)` (a clone of one
   `exec::VaultTools` per vault), then passes every
   received line to `server.handle_line(&mut host, line)` and writes each
   returned line back, ending each with a newline. The call is synchronous,
   so the app runs it on a worker thread per connection.
3. When the user changes the policy, the app updates the server and sends
   `protocol::tools_list_changed()`. When a proposal is resolved, the app
   calls `ProposalStore::accept`/`reject` with the revision shown in the
   UI. Outcomes reach the agent through `agent_inbox_wait` or a
   `notifications/claude/channel` message built with
   `protocol::channel_notification`.
4. Edits made in the editor go to `NoteProvenance::apply_edit`. Changes
   from outside the app go to `NoteProvenance::apply_external`, which uses
   `diff`.
5. Keeping state across restarts: `VaultState::to_json` gives the proposal
   store and every note's overlay (stored against its content hash; no
   note text); `VaultState::from_json` reads it back and
   `VaultTools::with_state` starts from it. A restored overlay counts only
   when the note still has the hash it describes, otherwise the note is
   `unknown` again. The app writes it to
   `<app data>/provenance/<vault id>/state.json` after tool calls and
   claims, best effort (src-tauri/src/mcp/server.rs).

## End-to-end smoke

`packaging/ci/mcp-smoke.sh` runs the built app under Xvfb with a temp HOME
and a sample vault, agent access switched on in `~/.opensidian.json`, and
drives `opensidian --mcp` with JSON-RPC. It presses Allow on the native
first-connect dialog with xdotool, then checks tools/list (24 tools in
Suggest mode), note_read, note_propose_edit (the note's sha256 on disk is
unchanged) and a note_edit refusal that names Edit mode. From the repo root:

    sudo dnf install -y xorg-x11-server-Xvfb xdotool   # once
    (cd src-tauri && cargo build --locked -j1) && packaging/ci/mcp-smoke.sh

The last line is `RESULT: PASS` (exit 0) or `RESULT: FAIL <why>` (exit 1).
