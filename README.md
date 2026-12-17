# Graph demo (media only)

Short screen recording of Opensidian: creating notes with
[[wikilinks]], then the local graph and the global graph view.
The app window fills the whole screen.

- `graph-demo.mp4`: full recording (1920x1080, H.264, about 88 s)
- `graph-demo.gif`: the graph part (960x540, 10 fps)
- `stills/*.png`: 7 frames (notes, local graph, global graph)

## Details

- Recorded: 2026-12-17, run rG5
- Build: real (non-devui) debug build of `develop` at
  `0755cdd4a6223c6f2e4c679ceab0c731956d879a`
- Display: 1920x1080 (Xvfb + openbox). App fullscreen; xwininfo proof:
  window 0,0 1920x1080 == display 0,0 1920x1080
- Vault: fresh empty `/tmp/demo-vault` (no personal data)
- How: xdotool scripted input; ffmpeg x11grab 20 fps -> libopenh264
  yuv420p +faststart (sped up 0.84x to fit 90 s); GIF via palettegen.

This is an orphan branch for media hosting only. It has no code and
no workflows.
