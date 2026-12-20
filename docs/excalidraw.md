# Excalidraw core plugin

A core plugin built on upstream [Excalidraw](https://github.com/excalidraw/excalidraw)
(`@excalidraw/excalidraw` 0.18.1, MIT), vendored as one bundle in `ui/vendor/excalidraw/`
(recipe and hashes in `ui/vendor/excalidraw/build/` and `ui/vendor/vendor.lock.json`).
The view wrapper `ui/plugins/excalidraw.js` is ours. It is a clean-room implementation and
contains no code from the community "obsidian-excalidraw-plugin".

## On / off

- Settings > Core plugins > **Excalidraw**. It is **on by default** and set per vault
  (`<vault>/.obsidian/core-plugins.json` `"excalidraw"`). A vault that does not have
  this key has it on; `"excalidraw": false` (what the switch writes when you turn it
  off) keeps it off.
- New drawings open on an empty canvas. The welcome screen (logo, heading, hints) is
  only shown when "Show splash screen in new drawings" is turned on in the
  Excalidraw options; it is off by default, also for an existing `excalidraw.json`
  that does not have the option.
- Turning it on does not turn on network access: "Allow network access" stays off and
  no consent question is asked until you turn that switch on yourself.
- The editor bundle is loaded on the first drawing opened, not at app start.
- While it is off, the plugin registers no view type and no extension, and loads no
  bundle. `.excalidraw.md` files open as plain notes.
- While it is on, the plugin has its own options pane (Settings > Core plugins >
  Excalidraw).

## Files

- `.excalidraw`: upstream's JSON scene format.
- `.excalidraw.md`: the markdown-wrapped format used by existing vaults. Files are read
  and written back in the format they came in (a ` ```json ` block or a
  ` ```compressed-json ` block). Frontmatter, Text Elements and Embedded Files are kept.
- A note opens in the drawing view when its name ends in `.excalidraw.md` or its
  frontmatter has the `excalidraw-plugin` key. With the plugin off it opens as a note.
- Saving is automatic, a moment after the last change, and again when the tab closes.
  Only edits you make count: opening and closing a drawing never rewrites the file.
  Drawing notes are saved like any note. Plain `.excalidraw` files go through a narrow
  backend call (`excal_io`) that can only read, replace or create `.excalidraw` files
  inside the vault.
- "Excalidraw: Create new drawing" (command palette, ribbon) makes `Untitled.excalidraw`
  in the current folder, or `Untitled 1.excalidraw` and so on if the name is taken.
- Images listed under Embedded Files (`<fileId>: [[path]]`) are shown from the vault.
  A path only counts if it names an image in the vault's image index (no `..`, no
  absolute paths, no URLs). Images load through the same `opensidian-img:` scheme as
  note embeds, and Settings › Security › Render media applies. An image that is refused
  or missing gets a notice, and the drawing stays editable. Vault images are never
  copied into the drawing's JSON.
- Images stored inside the drawing (`data:` URLs) are shown only if they are PNG, JPEG,
  GIF, WebP or SVG and the bytes match that type. An entry that is refused stays in the
  file unchanged.
- The drawing follows the app's light/dark theme as it changes. A theme change never
  saves the file.

## Coexistence with the community Excalidraw plugin

- Our view type is `os-excalidraw`. The community plugin's view type is `excalidraw`.
- When any plugin registers view type `excalidraw`, our core plugin steps aside. It
  drops its `.excalidraw` extension mapping in the same call, before the community
  plugin maps that extension, so the community plugin's registration succeeds.
- Settings then shows the core plugin as on but not loaded, with the note "Turned off
  while the community Excalidraw plugin is enabled". When the community view type is
  unregistered, the core plugin takes the extension back.
- In a restricted (untrusted) vault, community plugin code never runs, so the core
  plugin serves.

## Network

The default is **no network**. With the default setting the plugin makes zero outbound
requests:

- Fonts and assets are served from the vendored bundle (`EXCALIDRAW_ASSET_PATH`
  points at our own origin; upstream's esm.sh font fallback is removed at build time).
- None of these features are wired up: collaboration, export to a share link,
  web embeds/iframes, AI / text-to-diagram, image URL fetches, and upstream's own
  library-browser return flow (no return URL, no token, nothing fetched back).
- Anchor clicks inside the editor never navigate the page (upstream's own "Browse
  libraries" link, help and publish links included). Element links do nothing while
  network access is off.
- The app CSP is unchanged.

"Allow network access" (Settings › Excalidraw) is off by default. Turning it on asks a
native question (`opensidian: allow Excalidraw network access?`, Keep offline is the
default) that names what it enables. Turning it off never asks. With it on:

- a "Browse libraries" button in the drawing opens https://libraries.excalidraw.com in
  the system browser through `open_external` (the app's one external-URL path, scheme
  re-checked in Rust). A downloaded `.excalidrawlib` is imported from disk by the user;
- an http(s) element link opens in the system browser the same way.

The page itself still opens no socket: both are hand-offs to the system browser.

Where it is stored: only in the app settings (`~/.opensidian.json`, key
`excalidrawNet`), per vault folder, bound to the folder's identity like the vault trust
entry (a vault re-created at the same path is offline again). Rust `excal_net_set` is the
only writer (`src-tauri/src/excalnet.rs`). Nothing in a vault is read for it: a cloned
vault carrying `.obsidian/excalidraw-core.json` `{"allowNetwork": true}` stays offline.

The census token `[xnet:<n>|<kind>]` (while the plugin is on) counts every attempt by the
page to leave the app's origin (fetch, XMLHttpRequest, WebSocket, EventSource, `<img>` /
`<iframe>` src, `window.open`) and every hand-off to the system browser. It counts only;
enforcement is that nothing networked is wired, plus the unchanged CSP.
