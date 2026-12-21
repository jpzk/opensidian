# Web build: tauri command inventory

Every `#[tauri::command]` in `src-tauri/src`, with how the web (WASM) build serves it.
`scripts/web-cmds-check.sh` checks that this list matches the source exactly.

What each kind means:

- core: pure logic that lives in `crates/core` (no tauri). Desktop and web call the same function, and file access goes through the `Vault` trait (std::fs on desktop, OPFS on web).
- vault: a direct read/write/list/rename/delete or a config value, served by a thin call on the `Vault` trait. App-level config (sidebar width, theme, hotkeys, local storage) goes to `.obsidian/` in OPFS on web.
- stub (noop): a desktop lifecycle, probe or window hook. On web it returns a harmless default (false, null, empty or a constant) with no error, so the UI boot path stays the same.
- stub: a desktop-only feature (processes, sockets, HTTP, keychain, audio recording, native pickers, multiple vault windows, updates, community plugin store/runtime, window chrome). On web, invoke rejects with a handled `unsupported on web` error and the UI hides or disables the entry.

Count note: `grep -cF '#[tauri::command' src-tauri/src/**` reports 245 lines. 241 of them are real attributes, listed below. The other four are not commands: one is inside a string literal in a test assertion (`src-tauri/src/main.rs`, `clip.matches("#[tauri::command]")`), two are in the agent-access consent test `src-tauri/src/mcp/page_consent_red.rs` (a doc comment and a string compare), one is in a doc comment of `src-tauri/src/tplcmd.rs`. The check script prints both numbers and fails if they ever stop adding up.


## src-tauri/src/clip.rs

- `clip_text` -> stub
- `clip_has_text` -> stub
- `clip_set_text` -> stub

## src-tauri/src/main.rs

- `media_rename` -> stub
- `media_read` -> stub
- `pdf_info` -> core
- `attach_files` -> core
- `attach_typed` -> stub
- `paste_image` -> core
- `audio_token` -> stub
- `audio_rec_start` -> stub
- `audio_rec_go` -> stub
- `audio_rec_log` -> stub
- `audio_rec_started` -> stub
- `audio_rec_data` -> stub
- `audio_rec_stop` -> stub
- `list_folders` -> vault
- `create_dir` -> vault
- `remove_empty_dir` -> vault
- `list_notes` -> vault
- `list_images` -> core
- `qs_files` -> core
- `canvas_io` -> core
- `canvas_attach` -> core
- `read_note` -> vault
- `write_note` -> vault
- `create_note` -> vault
- `move_note` -> core
- `update_links` -> core
- `link_consent` -> core
- `set_link_consent` -> core
- `qs_new_name` -> core
- `strict_line_breaks` -> core
- `set_strict_line_breaks` -> core
- `props_mode` -> core
- `set_props_mode` -> core
- `props_types` -> core
- `set_prop_type` -> core
- `props_notes` -> core
- `props_index` -> core
- `readable_line_length` -> core
- `graph_settings` -> core
- `set_graph_settings` -> core
- `rename_note` -> vault
- `delete_note` -> vault
- `filehist_opened` -> core
- `filehist_files` -> core
- `filehist_versions` -> core
- `filehist_read` -> core
- `filehist_diff` -> core
- `filehist_restore` -> core
- `filehist_clear` -> core
- `vault_get` -> vault
- `get_sidebar_w` -> vault
- `set_sidebar_w` -> vault
- `read_workspace` -> vault
- `insert_datetime` -> core
- `write_workspace` -> vault
- `wsm_list` -> core
- `wsm_get` -> core
- `wsm_op` -> core
- `recent_vaults` -> stub
- `forget_vault` -> stub
- `reveal_vault` -> stub
- `rename_vault` -> stub
- `drop_vault` -> stub
- `pick_vault` -> stub
- `create_vault` -> stub
- `create_vault_dir` -> stub
- `open_vault_window` -> stub
- `switch_show` -> stub (noop)
- `switch_ready` -> stub (noop)
- `boot_reveal` -> stub (noop)
- `boot_progress` -> stub (noop)
- `log_spans` -> stub (noop)
- `graph_renderer_pref` -> stub (noop)
- `type_probe` -> stub (noop)
- `mac_chrome_probe` -> stub (noop)
- `smoke_css` -> stub (noop)
- `save_debounce_ms` -> stub (noop)
- `boot_notice` -> stub (noop)
- `home_dir` -> stub (noop)
- `pick_folder` -> stub
- `open_external` -> stub
- `list_dirs` -> stub
- `block_lines` -> core
- `render` -> core
- `render_view` -> core
- `render_blocks` -> core
- `highlight_blocks` -> stub
- `tags` -> core
- `tag_counts` -> core
- `backlinks` -> core
- `outline` -> core
- `outgoing` -> core
- `backlinks_ctx` -> core
- `unlinked_mentions` -> core
- `link_mention` -> core
- `vault_id` -> vault
- `ls_get` -> vault
- `ls_set` -> vault
- `get_rside_tab` -> vault
- `set_rside_tab` -> vault
- `get_theme` -> vault
- `set_theme` -> vault
- `snippets_scan` -> core
- `snippets_enabled` -> core
- `snippet_css` -> core
- `set_snippet_enabled` -> core
- `plugins_pin_ack` -> stub
- `plugins_state` -> stub
- `plugins_set` -> stub
- `plugin_io` -> stub
- `plugin_vfs` -> stub
- `spawn_allow_list` -> stub
- `spawn_allow_revoke` -> stub
- `security_get` -> stub
- `security_restart` -> stub
- `security_set` -> stub
- `security_mic_set` -> stub
- `security_dev_set` -> stub
- `desk_proc_spawn` -> stub
- `desk_proc_read` -> stub
- `desk_proc_write` -> stub
- `desk_proc_end` -> stub
- `desk_proc_kill` -> stub
- `desk_net_listen` -> stub
- `desk_net_accept` -> stub
- `desk_net_close` -> stub
- `desk_sock_read` -> stub
- `desk_sock_write` -> stub
- `desk_sock_end` -> stub
- `desk_sock_destroy` -> stub
- `desk_http_request` -> stub
- `desk_shell` -> stub
- `themes_scan` -> core
- `theme_css` -> core
- `get_css_theme` -> core
- `set_css_theme` -> core
- `get_quickfont` -> core
- `set_quickfont` -> core
- `get_fonts` -> core
- `set_font` -> core
- `font_families` -> stub (noop)
- `theme_seed_report` -> stub (noop)
- `vault_css_watch` -> stub (noop)
- `get_hotkeys` -> vault
- `set_hotkeys` -> vault
- `graph` -> core
- `graph_local` -> core
- `graph_view` -> core
- `search` -> core
- `list_bookmarks` -> core
- `bookmark_rows` -> core
- `toggle_bookmark` -> core
- `bm_folder_moved` -> core
- `bm_group_new` -> core
- `bm_group_rename` -> core
- `bm_title` -> core
- `bm_group_delete` -> core
- `bm_move` -> core
- `bm_add` -> core
- `bm_drag` -> core
- `bm_add_at` -> core
- `bm_add_view` -> core
- `bm_add_view_at` -> core
- `bm_graph_patch` -> core
- `bm_remove` -> core
- `win_rect` -> stub (noop)
- `tab_removed` -> stub (noop)
- `win_gesture` -> stub
- `win_move_proto` -> stub
- `win_drag_start` -> stub
- `win_minimize` -> stub
- `win_toggle_max` -> stub
- `win_close` -> stub
- `quit_arm` -> stub (noop)
- `quit_ready` -> stub (noop)
- `zoom` -> stub (noop)
- `zoom_get` -> stub (noop)
- `i18n_state` -> stub
- `i18n_load` -> core
- `i18n_set` -> core
- `vb_probe` -> stub (noop)
- `nob_probe` -> stub (noop)
- `psg_probe` -> stub (noop)
- `excal_io` -> core
- `excal_net_get` -> stub
- `excal_net_set` -> stub
- `move_file` -> stub
- `tree_extra_files` -> stub
- `agent_get` -> stub
- `agent_token_show` -> stub
- `agent_revoke` -> stub
- `agent_activity` -> stub
- `agent_set` -> stub
- `bases_cell` -> vault
- `bases_close` -> vault
- `bases_create` -> vault
- `bases_csv` -> vault
- `bases_csv_export` -> vault
- `bases_edit` -> vault
- `bases_filter_convert` -> vault
- `bases_filter_rows` -> vault
- `bases_formula_check` -> core
- `bases_list` -> vault
- `bases_net_get` -> vault
- `bases_net_set` -> vault
- `bases_new_item` -> vault
- `bases_open` -> vault
- `bases_open_src` -> vault
- `bases_query` -> vault
- `bases_summary_preview` -> vault
- `bases_view_conf` -> vault
- `bases_warm` -> vault
- `copy_file` -> stub
- `excal_font` -> stub
- `explorer_times` -> stub
- `export_pdf` -> stub
- `file_open_default` -> stub
- `file_reveal` -> stub
- `fold_heading` -> core
- `set_fold_heading` -> core
- `os_color_scheme` -> stub (noop)

## src-tauri/src/mdtable.rs

- `table_op` -> core

## src-tauri/src/plugin_store.rs

- `store_list` -> stub
- `store_detail` -> stub
- `store_install` -> stub
- `store_uninstall` -> stub

## src-tauri/src/secrets.rs

- `secrets_op` -> stub

## src-tauri/src/settings.rs

- `settings_model` -> core

## src-tauri/src/tplcmd.rs

- `tpl_list` -> stub
- `tpl_render` -> stub
- `tpl_apply_ops` -> stub
- `tpl_templater_import` -> stub
- `tpl_trigger` -> stub

## src-tauri/src/updates.rs

- `update_check` -> stub
- `update_auto` -> stub
- `update_dismiss` -> stub
- `update_auto_get` -> stub
- `update_auto_set` -> stub

## Totals

- core: 86
- vault: 41
- stub (noop): 25
- stub: 89

## UI on web

Where the UI offers a desktop-only feature, it asks `webOff(cmd)` (`ui/main.js`; `__OS_WEB.unsupported(cmd)` from `web/tauri-shim.js`, which reads `table.rs UNSUPPORTED` through the wasm export `unsupported_cmds`). On the desktop `webOff` is always false. Each line below names the command the UI checks; `scripts/web-cmds-check.sh` fails if a listed command is not stub-classed or the UI never checks it.

- guard: win_move_proto. Window frame: `wfArm` returns early (no drag, grips or Alt+Space strip), and `style.css` hides `#wframe` / `#wrz` under `html[data-os-web]`.
- guard: win_close. The "Close window" command is not registered, and `window.close` is not rerouted to the native close.
- guard: audio_rec_start. The Audio recorder core plugin never turns on: no ribbon button, no start/stop commands.
- guard: attach_typed. The "Insert attachment" command (a native file path) is not registered.
- guard: pick_vault. The vault switcher and "Switch vault" open the web Vault panel (import/export) instead of the native picker. The 0.9.9 intro screen (#577) is that picker: `showPicker` returns on this guard, so its row menu and folder drop (`reveal_vault`, `forget_vault`, `rename_vault`, `drop_vault`, all stubs) are never reached on web.
- guard: open_external. Clicked external links open in a new browser tab (http, https, mailto only).
- guard: update_check. "Check for updates" says the web app updates itself on reload.
- guard: update_auto. The automatic update check (develop #532/#545) is desktop-only: `updAutoStart` returns before it arms its timer (no `update_auto` call, no GitHub request, no update state file), and the Settings model has no "Check for updates automatically" row on web (core `settings::Overlay::auto_updates`), so `update_auto_get` / `update_auto_set` are never sent either; `update_dismiss` is only reachable from the toast, which never appears.
- guard: clip_has_text. Editor menu: Cut / Copy use the browser's own copy, Paste rows are disabled and point at Ctrl+V.
- guard: clip_set_text. "Copy URL" / "Copy" rows use the browser Clipboard API.
- guard: clip_text. Ctrl+Shift+V is left to the browser (paste as plain text).
- guard: plugins_state. Settings: the Community plugins entry is not shown.
- guard: security_get. Settings: the Security entry is not shown.
- guard: agent_get. Agent access (MCP, desktop-only: no server, socket, TCP port, token or native consent on web): `ui/agent.js` returns before it installs `__osAgent`, so the Agent access core plugin row, its Settings page and the activity badge are absent, and no `agent_*` command is ever sent.
- guard: excal_net_set. Excalidraw: "Allow network access" needs the native consent, which the web has no equivalent of, so the plugin gets no network hooks (`ui/main.js`, network stays off) and the switch in Settings › Excalidraw is disabled.

Native init scripts the web build does not have (no command involved):

- data-oscomp (develop #550 t2fix-b): the desktop's `page_window` adds an init script that puts `<html data-oscomp="0|1">` (is the X11 screen composited) before `ui/boot.js` runs. The web build has no such script, so the attribute is absent and `ui/boot.js` keeps its previous behaviour (`getAttribute("data-oscomp") !== "0"` is true: the same start as before #550, as on a desktop backend that cannot tell).
- dir="rtl" (develop #542): the desktop's `i18n_init_js` sets it for Arabic, Persian, Hebrew and Urdu before the first paint; on web `i18n_boot` (crates/web lib.rs) returns the same `rtl` set plus `dir`, and `web/tauri-shim.js` sets the attribute before the deferred ui scripts run. `ui/i18n.js` keeps it in step on a live switch on both.

## Web-only dispatch commands

Not tauri commands (no desktop twin), so not counted above:

- drop_into {dir, ticket}: an OS file drop on a file-explorer folder row lands the staged files in that folder (web-drop, `docs/web/drop.md`). Its staging half is the wasm export `drop_stage`; `attach_files` consumes the same tickets for the editor and canvas.
- bases_selftest {prefix?}: DEBUG BUILDS ONLY (`scripts/web-build.sh --debug`; `#[cfg(debug_assertions)]`, absent from release). Runs the Bases §6.1 conformance runner (`opensidian_core::bases::corpus`, the same code as the desktop `tests/bases_corpus.rs`) in the browser over the corpus that `crates/web/build.rs` embeds (`tests/bases_corpus`: INDEX, vault, `cases/0*`, `overrides/0*`). `prefix` "0" (default) = the 124 fmt cases (SPEC §5 P6 acceptance 2). Returns `{total, passed, failed: [{id, diff}], files}`.
