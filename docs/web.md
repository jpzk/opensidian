# Opensidian on the web (WASM + OPFS, installable PWA)

The web build runs the same Rust core as the desktop app, compiled to
`wasm32-unknown-unknown`. The vault lives in the browser's Origin Private
File System (OPFS). The `ui/` folder is shipped unchanged. A small shim
(`web/tauri-shim.js`) installs `window.__TAURI__` before the UI scripts run
and sends every `invoke` to the wasm `dispatch(cmd, args_json)`.

Status (branch `goal/wasm`): the core, the OPFS vault, editing/search/
backlinks/outline/graph, bookmarks/workspace/graph/theme settings, the PWA
manifest, CSP and service worker are in place and build on the box.
Vault import/export (zip, folder) with the persist() note is in.
Properties (mode, types.json, census) and canvas file I/O (canvas_io,
canvas_attach) run over the Vault trait. File recovery (filehist_*) keeps its
snapshots in the OPFS app store (app/history/, outside the vault, never
exported); its rules (settings file, plugin switch, size unit, line diff) are
core filerec, shared with the desktop. The Settings pane model and its vault
config files (canvas / core-plugins / daily-notes / file-recovery / hotkeys
.json, settings_model vcfg) are core settings, shared with the desktop; the web
overlay drops the Keychain pane, the plugin API row and Window corners. Still
open: the browser end-to-end runs, which need a box host with boxd browser
ops. See
`/workspace/goal/wasm-2/progress.md` for the live state.

## Layout

- `src-tauri/crates/core`: pure logic, with no tauri dependency
  (markdown/render, index/search, graph queries, props, outline, backlinks,
  tables, callouts, canvas, file history, dates, i18n). Every file access
  goes through the `Vault` trait.
- `Vault` implementations: `StdFsVault` (desktop, std::fs), `MemVault`
  (tests) and `OpfsVault` (web, async, via web-sys).
- `src-tauri/crates/web`: a cdylib built with wasm-bindgen. It exports
  `dispatch` and returns a Promise.
- `web/`: `tauri-shim.js`, `sw.js`, `manifest.webmanifest`, `icons/`.
- `scripts/web-build.sh`: the only build entry point. It is plain bash with
  no npm, node, bundler or python.

## Build

Requirements:

- rustc/cargo 1.98.0, the pinned channel (`rust-toolchain.toml`)
- the `wasm32-unknown-unknown` rust-std for 1.98.0. See
  docs/supply-chain.md, "Web build (wasm32)", for the sha256-verified way
  to get it without updating anything else.
- `wasm-bindgen-cli` at exactly the `wasm-bindgen` version in
  `src-tauri/Cargo.lock`. If it is missing, the script installs it with
  `cargo install --version =<locked> --locked` into the tools dir.

Commands:

    scripts/web-build.sh            # release build into ./dist
    scripts/web-build.sh --debug    # debug wasm, faster to build
    scripts/web-build.sh --out /some/dir

    # the core on its own, as checked in CI/box runs:
    cargo build -p opensidian-core --target wasm32-unknown-unknown --locked

Useful environment variables: `CARGO_TARGET_DIR`, `WEB_TOOLS`,
`WASM_SYSROOT` (a verified rust-std overlay), `WASM_BINDGEN` (path to a
matching wasm-bindgen binary), `OUT`.

What lands in `dist/`:

- `index.html`, with the CSP meta, manifest link and shim injected first
- `tauri-shim.js`, `sw.js`, `manifest.webmanifest`, `icons/`
- `ui/...`, the desktop UI as-is
- `pkg/opensidian_web.js` (ES-module glue) and `pkg/opensidian_web_bg.wasm`
- `BUILD`: the 16-hex build hash (sha256 over the shell). It is also
  stamped into `sw.js`.
- `SHA256SUMS`: a sha256 for every file in dist. Check it with
  `cd dist && sha256sum -c SHA256SUMS`.

The build fails if `Cargo.lock` would change (it builds with `--locked`),
if the wasm-bindgen-cli version doesn't match the lock, if a placeholder
is left in `sw.js`, or if a required shell file is missing.

## Run

Serve `dist/` as static files over **https** or **http://localhost**.
OPFS, service workers and installation all need a secure context. A
plain-http LAN address such as `http://192.168.x.y` does not work: the
app shows a boot error that names OPFS.

    # any static server you already trust, for example:
    busybox httpd -f -p 8080 -h dist    # then open http://localhost:8080/

The server needs to send `.wasm` as `application/wasm` (streaming
compile) and `.webmanifest` as `application/manifest+json`. Do not add
COOP/COEP or CSP headers that are weaker than the meta CSP.

The CSP, injected as a meta tag:

    default-src 'self'; script-src 'self' 'wasm-unsafe-eval';
    style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:;
    media-src 'self' blob:; connect-src 'self'; worker-src 'self';
    manifest-src 'self'; object-src 'none'; base-uri 'self';
    form-action 'none'

It allows no remote scripts and no `eval`. `wasm-unsafe-eval` is there
only so the wasm module can be compiled. If your server also sends a CSP
header, the browser enforces both, so the header must not be looser.

## Development: hot reload (dev only)

    scripts/web-dev.sh [--port 8080]    # then open http://127.0.0.1:8080/

One command for a quick edit loop. It builds once (`web-build.sh --debug`,
incremental, same `CARGO_TARGET_DIR`), assembles a **dev dist** in
`<target>/web-dev/dist` and serves it with a small std-only dev server
(`scripts/web-dev/server.rs`, compiled with plain `rustc`: not a crate, not
in `Cargo.lock`, never part of a release).

- `ui/` or `web/` edit: the changed file is copied into the dev dist (no
  cargo) and the page reloads, usually in under a second.
- `crates/web` or `crates/core` edit: incremental cargo build + wasm-bindgen
  in the background, then only `pkg/` is replaced and the page reloads. A
  compile error is printed and the last good build keeps being served.
- Reload channel: `dev-reload.js`, injected into the dev `index.html` only,
  long-polls `GET /__dev/reload?since=<generation>` and calls
  `location.reload()`. The reload count is `<html data-os-dev-r>` and the
  census token `[webdev:r=<n>]`.
- No service worker in dev: the shim's registration is switched off,
  `dev-reload.js` unregisters any worker of the origin, and the dev `sw.js`
  is a kill switch for one left over from a release build. Still, prefer a
  port you never used for a release build: same origin = same OPFS vault.

Why a Rust dev server and not `busybox httpd`: the reload channel needs a
long-lived request (or a CGI per poll), and the path checks and MIME types
should not depend on the httpd build. About 300 lines of std are simpler
than httpd + a second reload process.

Security: it binds 127.0.0.1 / ::1 only (anything else is refused), serves
only a directory carrying the dev marker, and answers 403 to any path that
leaves the dist (`..`, an encoded `/` `\` or NUL, a symlink pointing
outside). **Never deploy the dev dist**: `web-build.sh` runs
`scripts/web-dev-guard.sh` on every dist it builds, and the guard fails on
the dev marker (`OPENSIDIAN_WEB_DEV_NOT_FOR_RELEASE`), `dev-reload.js` or
`/__dev/reload`. Run it on anything you deploy:

    scripts/web-dev-guard.sh dist

## OPFS limits (read before trusting it with notes)

- **Private to the browser profile and origin.** The vault is not a
  folder you can open in Finder, Explorer or another app. Different
  origins (`localhost:8080` vs `localhost:8081`, http vs https) have
  different vaults.
- **Can be evicted.** Storage is "best effort" until the origin is granted
  persistent storage. Under disk pressure, or when the user clears site
  data or browsing history, the browser may delete the whole vault without
  asking. Safari also removes script-written storage for sites that have
  not been used for 7 days, unless the site is installed to the Home
  Screen.
- **Quota.** This is a share of free disk that the browser decides; check
  it with `navigator.storage.estimate()`. Large attachment folders can hit
  it, and writes then fail with QuotaExceededError.
- **No file watcher.** Changes come only from this app. Other tabs on the
  same origin are kept in sync through a BroadcastChannel
  (`__OS_WEB.externalChange`).
- **Not a backup.** Export regularly (see below).

Desktop-only features return a handled error whose message starts with
`unsupported on web: <cmd>`, and the UI hides or disables them. These are
process and shell plugins, desk_net/desk_http, the keychain, audio
recording, native dialogs and pickers, updates, tray and OS-specific
features. Agent access (MCP: the local socket, TCP port, token and native
consent) is desktop-only too: none of it is compiled into the web build
(crates/web and crates/core do not depend on mcp-core), every `agent_*`
command answers `unsupported on web`, and the Agent access core plugin is
not offered. The Excalidraw core plugin works offline on the web; its
"Allow network access" needs the native consent, so it stays off there
(`excal_net_get` / `excal_net_set` are unsupported). The full mapping is in
docs/web/commands.md.

## Import / export

The **Vault** button (bottom left) opens the browser-vault panel. It has
the persistence note, the storage status (persistent or best-effort, and
how much is used of the quota), and these actions:

- **Export .zip** downloads the whole vault as
  `opensidian-vault-YYYY-MM-DD.zip`, `.obsidian` and empty folders
  included, all under one folder named after the vault. Browser-local
  machine settings (theme, sidebar width, hotkeys) live in
  `OPFS:/app/opensidian.json`, outside the vault, so they are not in the
  export.
- **Import .zip…** or **Import folder…** (`<input webkitdirectory>`), or
  drop a `.zip` or a folder on the drop zone (folders are walked with
  `webkitGetAsEntry`). If every member sits under one folder (a zipped
  vault folder, a picked folder) that folder is stripped, so its contents
  land at the vault root. `.obsidian`/`.trash` are never stripped.
- **Merge** is the default: files with the same path are overwritten and
  everything else stays. **Replace** empties the vault first and asks for
  confirmation. It runs only after the whole archive has parsed and is
  known to hold at least one file, so a broken zip deletes nothing.
- The result lists the files and folders written, and every skipped
  member with its reason. Skipped members are encrypted entries, methods
  other than stored/deflate, unsafe names (`..`, absolute or drive
  paths), duplicates, and paths the vault refuses. OS junk
  (`__MACOSX`, `.DS_Store`, `Thumbs.db`, `desktop.ini`) is dropped
  silently.
- Limits: 200,000 entries and 2 GiB of declared uncompressed data per
  import. Each entry must inflate to exactly its declared size and match
  its CRC-32, otherwise the whole import is refused (zip-bomb and
  corruption guard). Export writes classic zip (no zip64): at most 65,535
  entries and 4 GiB. Import reads zip64.
- The first import or export calls `navigator.storage.persist()`. That
  call needs a user gesture in some browsers, so it is not made at
  page load. `<html data-os-persist>` shows the result.

After an import the page reindexes and emits `vault-changed` (the same
path as an external change), and the other tabs of the origin follow
over the BroadcastChannel. Code: `crates/core/src/vaultzip.rs` (format,
safety, Vault walk), `crates/web` `import_zip`/`import_files`/`export_zip`,
and the panel in `web/tauri-shim.js`. Harness hooks:
`window.__OS_WEB.importZip/importFiles/exportZip`.

## Service worker: a persistent, origin-wide proxy

`sw.js` precaches only the versioned app shell: index.html, the shim,
`ui/*`, the wasm and glue, fonts and icons. The cache is named
`opensidian-shell-<build hash>`. Shell files load from the cache first,
and page loads get the cached `index.html`, so the app starts offline. It
never handles non-GET, cross-origin or non-shell requests, and never
caches vault data, which stays in OPFS.

**Why this matters for deploys:** once installed, the worker serves the
app even when the server has new files. A bad deploy keeps being served
until a fixed build is installed.

How updates work:

1. Each build has a new hash, so the bytes of `sw.js` change and the
   browser installs the new worker in the background. The browser checks
   for that at least every 24h, and on page loads.
2. The new worker **waits**: it does not call skipWaiting on its own.
3. The page shows "Update available [Reload] [Later]". Reload sends
   `SKIP_WAITING`, the new worker activates and deletes the old
   `opensidian-shell-*` caches, and the page reloads once.

`<html data-os-sw>` shows the state: `off`, `registered`, `controlled`,
`update` or `error`.

Forcing an update or getting rid of a bad worker:

- Deploy a fixed build. The new `sw.js` bytes are enough, and users then
  get the prompt. Serve `sw.js` with `Cache-Control: no-cache` so the HTTP
  cache cannot delay the update check.
- One user, from the browser: DevTools, Application, Service Workers:
  "Update", or "Unregister" and reload. Or, in Chrome, open
  `chrome://serviceworker-internals`.
- One user, from the console:

      navigator.serviceWorker.getRegistrations()
        .then(rs => Promise.all(rs.map(r => r.unregister())));
      caches.keys().then(ks => Promise.all(
        ks.filter(k => k.startsWith("opensidian-shell-"))
          .map(k => caches.delete(k))));

  Then reload. This leaves OPFS, and so the vault, alone.
- Every user, from the server: send `Clear-Site-Data: "cache"` on a
  response from the origin. **Do not** send `"storage"` or `"*"`, because
  those also wipe OPFS, which means every user's vault.
- Kill switch: deploy a `sw.js` that calls `self.registration.unregister()`
  in activate. Only use this when the app itself is broken.

## iOS / Safari notes

- Install: Safari, Share, "Add to Home Screen". There is no install
  prompt. On Chrome or Edge desktop, use the install icon in the address
  bar.
- OPFS needs Safari 15.2+ (iOS 15.2+). Synchronous access handles are not
  used, so the main-thread async API is enough.
- Storage: an installed web app has its own storage, separate from Safari
  tabs. A vault imported in a Safari tab is not visible in the Home Screen
  app, and the other way round. Import inside the app you plan to use.
- Eviction: Safari's 7-day limit on script-written storage does not apply
  to Home Screen web apps, so install it on iOS. Even so, `persist()` is
  not a guarantee there. Export often.
- Removing the Home Screen app deletes its storage, including the vault.

## Verifying a build

    scripts/web-build.sh
    (cd dist && sha256sum -c SHA256SUMS)
    grep -c "const BUILD" dist/sw.js && cat dist/BUILD

The browser end-to-end runs (import, edit, reload-persist, CRUD, search,
backlinks, outline, graph, props, canvas, history, export, plus the PWA
offline and update checks) use boxd browser ops and write logs and
screenshots under `/workspace/goal/wasm/e2e/`. They have not run yet,
because the current box host has no browser tool.
