# #641 screenshots
ours-* = real build db6dc64d (sha256 66c5fbbd…); develop-* = develop 4ee4d64f baseline; before-fix-m1 = 947cdb3c.

Update: ours-*.png re-shot on the real non-devui build of new-decor head b151b41f (binary sha256 833177a6...), after the review-bot fixes.

## Built-in themes (#641 follow-up): ours-<layout>-<theme>-<mode>.png
These are real non-devui builds of new-decor head b151b41f67f4eb2c75e3fb67df18095f1d5d9b88, built as develop base 4ee4d64f plus the clean worktree patch. Binary sha256 is 94089144574f1c70091a810fe89962d34548dd73081f9030ac510966b1b52039. Window size is 1280x800 and the vault fixture is the same as real-run3.
Themes: material-gruvbox, solarized, minimal, each in light and dark.
Layouts:
- m1: vertical split
- m2: one pane with several tabs, including the + new-tab icon
- m3: horizontal split
- m1min: vertical split with both sidebars collapsed
- m4min: horizontal split with both sidebars collapsed

Each PNG has a .json next to it with the same name. Its `theme` (light/dark) and `vtheme` ("2:<Theme>") fields show which theme and mode were applied. The probe stops with an error if they don't match the requested theme and mode.
Findings: themes-FINDINGS.md.

## #641 Solarized fix (new-decor a334b3c1, real build, harness i641 bdd9a262, run rN3)

- `fix-<layout>-solarized-<light|dark>.png` (+ json): Solarized after the flat-theme fix (body.os-deco-flat). Before = `ours-<layout>-solarized-<mode>.png` above (b151b41f).
- `fix-m1-<theme>-<mode>.png`: the m1 layout of the other themes on a334b3c1. m1 is the only layout with both sidebars and an open folder, so the requested fold guide, vault footer and narrow-strip changes show there.

## #642 Solarized sidebar contrast (new-decor 7e2ba640, real build, harness i641 bdd9a262, run rN4)

- `c642-<layout>-solarized-<light|dark>.png` (+ json): Solarized with the ribbon and sidebars about 30% closer to the card (CIEDE2000). Same 5 layouts and geometry as the `fix-` shots (a334b3c1).
- `c642-ba-m2-solarized-<light|dark>.png`: m2 before (left, a334b3c1) and after (right, 7e2ba640).
