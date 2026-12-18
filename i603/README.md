# #603: graph labels ignore the interface font (media only)

Screenshots for https://github.com/jpzk/opensidian/issues/603

- Build: published Opensidian 0.9.9, `opensidian-0.9.9-x86_64-portable.AppImage`
  (sha256 ae92940b3091e308c73533f4946efa34730a829665acdb89dc0c65d4cc4b23a2,
  verified against the signed SHA256SUMS of the v0.9.9 release)
- Platform: Linux (Fedora 44), X11 (Xvfb 1280x800), default light theme
- Vault: six small linked notes, no personal data
- Interface font: DejaVu Sans Mono (Settings > Appearance > Interface font)
- WebGL off (Settings > Security), so the graph uses the 2D canvas path

Files:
- `graph-labels-vs-interface-font.png`: full window. File explorer and tab
  title use DejaVu Sans Mono; the graph labels are drawn in the default
  sans-serif.
- `graph-labels-vs-file-explorer-2x.png`: 2x crop of the same frame
  (file explorer items vs graph labels).
