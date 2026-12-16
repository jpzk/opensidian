# Agent suggestions (MCP Suggest mode): how they look today

Screen recordings for the design discussion about how agent suggestions look in Opensidian.

- Build: real (non-devui) build of `develop` at commit 54dddd838e91023a1923fb1267e2ba4ad3e88089
- Recorded: 2026-12-16 on Linux (Xvfb 1280x800, ffmpeg x11grab, H.264 (libopenh264) yuv420p; light video sped up to 0.85x duration)
- Demo vault: /tmp/demo-vault with three made-up notes (Project plan, Meeting notes, Reading list)
- Flow: Settings > MCP > Advanced > access mode Suggest > Save > native consent window > Allow;
  then a scripted MCP client calls note_propose_edit three times (replace in the open note,
  insert in the open note, replace in a note that is not open) and proposal_status.

Files
- agent-suggest.mp4: light theme, full flow
- agent-suggest-dark.mp4: dark theme, short clip
- agent-suggest.gif: core moment
- stills/*.png: key frames

This branch holds only media. It has no code and no workflows.
