# Excalidraw core plugin

A core plugin built on upstream [Excalidraw](https://github.com/excalidraw/excalidraw)
(`@excalidraw/excalidraw` 0.18.1, MIT), vendored as one bundle in `ui/vendor/excalidraw/`
(recipe and hashes in `ui/vendor/excalidraw/build/` and `ui/vendor/vendor.lock.json`).
The view wrapper `ui/plugins/excalidraw.js` is ours. It is a clean-room implementation and
contains no code from the community "obsidian-excalidraw-plugin".

## On / off

- Settings > Core plugins > **Excalidraw**. It is **off by default** and set per vault
  (`<vault>/.obsidian/core-plugins.json` `"excalidraw": true`). A vault that does not have
  this key keeps it off.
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
  web embeds/iframes, AI / text-to-diagram, and image URL fetches.
- Link clicks inside the editor are cancelled.
- The app CSP is unchanged.

"Allow network access" in the options pane is off by default. Turning it on asks for
native consent, which names what it enables. Once granted, "Browse libraries" opens
libraries.excalidraw.com in the system browser. A vault file alone cannot turn network
access on: the grant also has to be recorded on the app side.
