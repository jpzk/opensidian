# PR #556 "Window frame style" — Linux screenshots

Reviewed head: 51618d6e (feature) vs develop 57f218ad (before). Release builds, 1280x800 virtual screen.

- E1 = weston 15 (Wayland compositor, nested, no server-side decorations — like GNOME); app runs as a native Wayland client.
- E2 = Xvfb + openbox 3.6 (server-side decorations) + picom (compositor), X11.
- E3 = bare Xvfb, no window manager.

File names: `<env>-<after|before>-<hidden|opensidian|native|default>-<light|dark>[-<state>].png`.
`default` = no windowFrameStyle key in the config (what upgrading users get). `-corner-*` = 48x48 crop scaled 4x.
`-after-drag`, `-after-resize`, `-maximized`, `-minimized`, `-after-close` = state after the behaviour check.
