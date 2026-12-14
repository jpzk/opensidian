# RECON web-drop (goal web-drop, 2026-12-14) — base origin/goal/wasm-rb 34b6d94a
CLEAN ROOM: everything below is from OUR code (src-tauri, ui, web, crates) and our harness phases.
Stock was not inspected; where stock behaviour is mentioned it is quoted from our own earlier black-box
recon notes in code comments (pdfdrop / osdrop / cv-drop).

## 1. Desktop drop path today (what lands where)
Transport: XDND at the GTK layer (src-tauri/src/xdnd.rs). A drag whose uri-list names >=1 LOCAL file and
that offers no browser-only target (text/x-moz-url etc.) is claimed; the paths go into a one-shot ticket
(dropticket.rs, 32 hex, per window, single use, expiry) and the page gets `drop-files` with payload
`[{ticket, names}, x, y]` (x/y physical webview px). The DOM never sees the file DataTransfer.

UI (ui/main.js:14887 listener -> attachDrop(offer, {x,y}), main.js:11014):
- CANVAS first: `CanvasDrop.claim(at)` = the board whose `.canvas-wrapper` is under the point
  (elementFromPoint(x/dpr, y/dpr)). Then `CanvasDrop.attach` (ui/plugins/canvas-drop.js:394): calls
  attach_files with note = the board path, refreshes the tree, places ONE file card per copied path at the
  drop point (top-left; several -> arrange-grid), one history step, requestSave. Refusals -> Notice + banner.
- EDITOR: `dropAt(at)` focuses the pane under the point, caret = caretRangeFromPoint -> Ed.pos (below
  the last row = end of note); census [dropat:l.c]. No editable note under the point -> the FOCUSED
  editor's caret. Reading view -> refused ("switch to editing"), no write. No note -> "open a note first".
  attach_files(note, ticket) -> `a.text` (links joined by "\n") inserted at the caret via edEdit
  (normal save path = the note is saved by the debounced writer), tree refreshed first (R29.11 so the
  embed resolves on first paint). Census [drop:<copied>/<refused>], banner #dropmsg 4 s.
- EXPLORER: there is NO explorer-folder target on desktop. A drop over the file tree is not a pane ->
  dropAt false -> falls to the focused editor's caret (attachment folder). Folder-targeted import is
  therefore NEW on web (goal requirement), see §3.

Rust rules (src-tauri/src/main.rs attach_drop :1135, attach_one, drop_rule :459, attach_name, cand_names):
- DEST = attachment folder: `.obsidian/app.json` attachmentFolderPath; "" / "/" / "." -> vault root;
  plain vault-relative folder -> created (mkdir_p, ancestor canonicalised inside the vault);
  `./sub` (note-relative) or anything safe_rel refuses -> vault root + visible notice. Never outside root.
- TYPE allowlist (S4): images png jpg jpeg gif webp svg (IMG_TYPES) cap 32 MiB (MAX_IMG_BYTES), no sniff;
  pdf cap 256 MiB (pdf::MAX_PDF_BYTES) and content must start with `%PDF-`. EVERYTHING ELSE refused:
  "<name>: .<ext> is not a file type Opensidian can attach". So a dropped .md / .canvas / .html is REFUSED
  on desktop today.
- NAME (S3): basename only; NUL / any char::is_control refused; safe_rel: no `..`, no absolute, no hidden
  (leading '.') component -> a name starting with '.' (e.g. `.obsidian`, `.hidden.png`) is refused
  "unsafe file name"; exactly one component (no '/'). NOTE: desktop does NOT strip bidi chars
  (U+202E etc. are not char::is_control (they are Cf)); web adds that (§3), desktop unchanged.
- SOURCE (S1): symlink / dir / fifo / socket / device refused ("not a regular file", "symlinks are not
  copied"). FOLDERS are refused, not recursed. Remote URLs refused ("remote images are disabled").
- COLLISION (R31.4/S5): candidates `name`, `stem 1.ext`, `stem 2.ext` ... up to 999; never overwrite
  (RENAME_NOREPLACE); 1000 deep -> refused.
- LINK: every attached file -> `![[<leaf name>]]` (embed, the final unique name), joined by "\n".
- MOVE vs COPY: images MOVED (source unlinked after a verified commit), pdf COPIED. (Not applicable on web:
  a browser never gets the source path.)
- Result `Attached {text, copied[vault paths], refused[sentences], kept[]}`; whole-drop errors: Empty,
  NoNote ("open a note first"), BadAttachDir.
- index_attached: the new images are added to the index.

Security the harness asserts (989-secdrop): (a) a real XDND png drop is moved into the vault, embed at the
drop line; (b) a page script calling attach_files with raw paths / a path as ticket / an unminted ticket /
an outside pdf is REFUSED and touches nothing; (c) a browser-flavoured drag naming a local file is not
treated as a file drop. 975-osdrop / 978-droplink / pdfdrop: drop point, move, pdf copy.
SVG/HTML: vault images are served with SVG_CSP (sandbox, no script); embeds are <img> (no script).

## 2. Web build today (goal/wasm-rb)
- web/tauri-shim.js: invoke -> wasm dispatch; event listen/emit local; vault panel (#os-web-vault) has
  the only drop zone (zip / folder import via webkitGetAsEntry -> import_files).
- crates/web/src/table.rs: attach_files, attach_typed are UNSUPPORTED (`unsupported on web: ...`).
- No document-level dragover/drop handler: a file dropped anywhere else is the browser default = the
  page navigates to the file (file:// or blob view) -> app state lost; over CM6 a file drop may be eaten
  or inserted as text depending on browser.
- Vault trait (core vault.rs): read/write(create-or-truncate)/list/rename/delete/stat/mkdir; OPFS impl
  (opfs.rs, createWritable). No create-new primitive -> collision check = stat before write (the wasm
  backend is single-threaded per tab; another TAB could race - documented, same as canvas_attach EEXIST).
- web embeds (embeds.rs): images -> <img data-web-media> + blob: URL from OPFS (an <img> never runs SVG
  script); pdf -> placeholder span. Nothing dropped is ever put in an iframe/document context.

## 3. Web design (chosen)
Goal: same UI event as desktop so ui/ stays shared and desktop is byte-for-byte unchanged.
1. Shim: window-level CAPTURE listeners for dragenter/dragover/drop. Only when `dataTransfer.types`
   includes "Files" (an OS file drag); text/html/internal drags (tree row -> editor, canvas cards, the
   ui's own DnD) are untouched. dragover: preventDefault (+ dropEffect "copy") EVERYWHERE -> the browser
   never navigates to a dropped file. drop: preventDefault + stopImmediatePropagation, except inside the
   vault import dialog (#os-web-vault keeps its own zip/folder import).
2. Read: DataTransfer.items -> webkitGetAsEntry: a directory entry is REFUSED with a notice (desktop
   refuses dirs: NotAFile "not a regular file"; recursing would invent a policy desktop does not have and
   a folder import already exists in the Vault panel). Files: File objects; size checked against the
   largest cap BEFORE reading bytes (no 2 GB arrayBuffer).
3. Stage: new wasm export `drop_stage(names, sizes, datas)` -> one-shot ticket (same shape as desktop:
   32 hex, single use, short expiry, max entries) held in the backend; bytes over the hard cap are not
   read (data = null, size kept, so Rust refuses with TooBig).
4. Target by the drop point (clientX/Y, sent as physical px = css px * dpr, the desktop payload unit):
   - over a FOLDER row of the file explorer (`#tree .trow` folder, data path) or a file row (-> its parent
     folder) -> dispatch `drop_into` {dir, ticket}: files land IN THAT FOLDER, no link inserted; the shim
     emits vault-changed {added} so the tree refreshes + banner via the same #dropmsg? (no: ui owns
     dropSay) -> census attribute on <html data-os-webdrop> + the ui's own refresh. Explorer root (empty
     tree area) -> vault root.
   - anywhere else -> emit("drop-files", [{ticket, names}, x, y]) = EXACTLY the desktop payload ->
     ui attachDrop decides canvas vs editor; attach_files (now served by crates/web) applies the rules.
5. Rust (crates/core new module `drop.rs`, pure, shared by web; desktop keeps its own fs code untouched):
   name check (desktop S3 + bidi/format chars refused, + never a config dir: leading '.'), type rule
   (desktop drop_rule + web-only `md` and `canvas` as LINKS `[[name]]`/`[[name.canvas]]`, see §4),
   caps, %PDF- magic, candidate names (identical scheme), link text, refusal sentences (same wording).
   crates/web: attach_files(note, ticket) -> attachment folder per app.json (same resolution), stat-free
   unique name (list once, pick first free candidate), write, index learns it; drop_into(dir, ticket).
   All writes via core `norm()` paths -> no `..`, no absolute, and the dest is never under `.obsidian`
   / any hidden dir (dir component starting with '.' refused).
6. attach_typed stays UNSUPPORTED (a typed local path means nothing in a browser).

## 4. Decisions to flag
- .md in the editor: desktop refuses it (S4 allowlist). The goal's test case drops an .md into the editor
  and expects a file + link. Web therefore accepts `md` (cap 16 MiB, must be UTF-8) and `canvas` (cap
  core CANVAS_MAX 16 MiB, must parse as JSON) inserted as a LINK `[[stem]]` for md (the wikilink form our
  notes use, no extension) and `[[name.canvas]]`; images/pdf as `![[name]]` like desktop. Desktop
  unchanged (its allowlist is a desktop-side decision outside this goal's scope).
- Other types (html, svg-with-script, exe, zip): html/exe/zip refused like desktop; svg accepted like
  desktop (it is an image) and only ever rendered through <img> (no script execution); e2e asserts an
  svg with <script> does not run.
- Folders: refused with a notice (desktop parity), see §3.2.
- Size: per-type caps as desktop (img 32 MiB, pdf 256 MiB, md/canvas 16 MiB); a too-big file is never
  read into memory; refusal sentence "<name>: N MB is over the M MB limit".

## 5. Browser e2e feasibility (box)
No boxd `browser` tool on the host (bx tools: display/exec/sys only). The box has WebKitGTK 2.52.1
MiniBrowser (/var/tmp/gate-boxd/env/sysroot/usr/libexec/webkit2gtk-4.1/MiniBrowser, run.env) and
`--features` lists StorageAPI, FileSystem, FileSystemWritableStream, AccessHandle (off by default; the
wasm-hot goal saw "navigator.storage unavailable" without them). Plan: display lease, busybox httpd on
127.0.0.1 (secure context), MiniBrowser --features=+StorageAPI,+FileSystem,+FileSystemWritableStream,
+AccessHandle, an e2e script injected into a COPY of dist (index.html + e2e-drop.js, test-only) that
builds synthetic DragEvents with `new DataTransfer()` + items.add(File), dispatches them at element
coordinates, then verifies OPFS (navigator.storage.getDirectory) + note text + node count + location.href
unchanged, and reports `WEBDROP PASS|FAIL <detail>` in document.title, read with wait_title + screenshot.
