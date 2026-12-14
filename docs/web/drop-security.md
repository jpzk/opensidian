# Web drop: security self-review

Scope: feat/web-drop on goal/wasm-rb 34b6d94a. Files: `web/tauri-shim.js`
(drop listeners), `crates/core/src/drop.rs` (pure rules), `crates/web/src/drop.rs`
(tickets, landing), `crates/web/src/backend.rs` (`attach_files`, `drop_into`,
`pdf_info`), `crates/web/src/lib.rs` (wasm exports `drop_cap`, `drop_budget`,
`drop_stage`). Desktop code (`src-tauri/src`, `ui/`) is unchanged.

Threat model: the attacker controls the dropped files, meaning their names, bytes,
sizes, and whether an entry is a folder. A page script can also call the wasm
exports and dispatch commands directly. The vault boundary is the OPFS `vault/`
directory, and the app's own state lives next to it in `app/`.

## 1. Path traversal and config directories
- Names are a single basename. `core::drop::safe_name` refuses: empty names, names over
  255 bytes, `.` and `..`, leading dots (hidden files, `.obsidian`), leading or trailing
  spaces and dots, `/`, `\`, `:`, control characters, and bidi, zero-width or other
  invisible characters (`is_deceptive`). It never repairs a bad name; it refuses it with
  a notice. Unit test: `names_traversal_hidden_control_bidi_are_refused`.
- Target folders go through `core::drop::safe_dir`. It applies `vault::norm`, which
  rejects absolute paths and `..`, and it refuses any component that starts with `.`
  or contains control or deceptive characters. `drop_into` also requires the folder to
  already exist. Unit tests: `dirs_never_hidden_or_outside` and
  `web_drop_attach_files_and_drop_into`, which covers `../x`, `/abs`, `.obsidian`,
  `a/../..`, and a missing folder.
- The attachment folder comes from `.obsidian/app.json` `attachmentFolderPath` via
  `attach_dir`. If it is not a safe folder, the file goes to the vault root and the
  user gets a notice. Nothing is ever written into `.obsidian` or another config
  folder. The e2e check `S-nothing-into-config` covers this.
- Writes only go through the `Vault` trait, which is rooted at OPFS `vault/`. The
  e2e check `S-nothing-outside-vault` scans every OPFS path outside `vault/`. No
  dropped name may appear there, and no dropped bytes may either (PNG/PDF magic, md
  body, `<svg`, the script marker). The only outside paths allowed to change are
  `app/history/*` and `app/opensidian.json`.

## 2. Overwrite, collisions, and resource limits
- Files are never overwritten. A name collision becomes `stem N.ext` (`cand_names`),
  checked against list+stat when the file lands. Unit test:
  `land_rules_collisions_and_confinement`. e2e: `img 1.png`.
- Size caps follow the desktop: images 32 MiB, PDF 256 MiB. Web-only types: md 16 MiB,
  and `.canvas` must be a JSON object. There is also a 512 MiB staging budget per
  drop, at most 256 entries, and at most 4 pending tickets with a 60 s TTL, each
  single-use. The shim asks `drop_cap` and `drop_budget` before it calls
  `arrayBuffer()`, so a file that is over its cap is never read into memory. Rust
  checks again on the bytes it actually received (`check_bytes`). The over-cap
  notice names the file and the limit (e2e `S-refusal-notice`).
- Tickets are 32 hex characters. A replayed or unknown ticket is an error (unit test
  `tickets_are_single_use_and_bounded`).

## 3. Types and script execution
- Only allowlisted types are accepted: png jpg jpeg gif webp svg, pdf (must start
  with `%PDF-`), md (must be UTF-8), and canvas (must be a JSON object). Everything
  else is refused with the desktop's wording, including `.html`, `.js` and
  executables. e2e: `S-html-refused`.
- Folders are refused with "not a regular file", the same as the desktop
  (RECON section 3). There is no recursive import, so a folder drop cannot be used
  to plant a deep tree or hidden files.
- SVG is stored as bytes and shown as an image (`![[x.svg]]` to `<img>`). Browsers
  do not run scripts in an SVG loaded as an image. The e2e drops an SVG that contains
  both `onload` and `<script>`, then checks that `window.__webdropPwn` is never set
  (`S-no-script-ran`).
- `pdf_info` on web returns `null` (the desktop "no info" placeholder) and reads no
  vault bytes, so the dropped PDF is never parsed on web.

## 4. Navigation and event hijack
- Window capture listeners call `preventDefault` on every `Files` dragenter,
  dragover and drop. A drop therefore never navigates the page or opens the file
  (e2e `N-href-unchanged`, `N-no-unload`). Text and link drags are left
  alone (`N0-textdrag-untouched`). The vault import dialog keeps its own drop zone.
- `stopImmediatePropagation` on a file drop stops CodeMirror from pasting the raw
  bytes or text of a dropped file into the note. That was the RED behaviour on
  wasm-rb (e2e `E-no-raw-file-text`).

## 5. Dependencies and desktop
- No new crates and no npm. `Cargo.lock` is unchanged (`LOCK-UNCHANGED`).
  audit, deny and vet results match the wasm-rb baseline.
- The desktop drop path (`xdnd.rs` and `attach_drop`) is untouched. secdrop and the
  8 smoke phases are green on the head.

## Residual risks
- A hostile page script running in the same origin could already write to OPFS
  directly. The drop API does not widen that.
- A dropped `.md` is user content and is rendered by the normal markdown renderer
  with its existing sanitisation. That surface is the same as typing the content.
