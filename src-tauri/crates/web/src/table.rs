// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* The two stub classes of docs/web/commands.md, as data. scripts/web-cmds-check.sh
   checks that UNSUPPORTED equals the doc's "-> stub" list and NOOP the doc's
   "-> stub (noop)" list, so the doc and the dispatcher cannot drift apart. */
use serde_json::{json, Value};

/// Desktop-only features: invoke rejects with `unsupported on web: <cmd>`.
pub const UNSUPPORTED: &[&str] = &[
    "clip_text", "clip_has_text", "clip_set_text",
    "attach_typed",
    "audio_token", "audio_rec_start", "audio_rec_go", "audio_rec_log", "audio_rec_started", "audio_rec_data", "audio_rec_stop",
    "pick_vault", "create_vault", "create_vault_dir", "open_vault_window", "pick_folder", "open_external", "list_dirs",
    "plugins_pin_ack", "plugins_state", "plugins_set", "plugin_io", "plugin_vfs",
    "spawn_allow_list", "spawn_allow_revoke",
    "security_get", "security_restart", "security_set", "security_mic_set", "security_dev_set",
    "desk_proc_spawn", "desk_proc_read", "desk_proc_write", "desk_proc_end", "desk_proc_kill",
    "desk_net_listen", "desk_net_accept", "desk_net_close",
    "desk_sock_read", "desk_sock_write", "desk_sock_end", "desk_sock_destroy",
    "desk_http_request", "desk_shell",
    "win_gesture", "win_move_proto", "win_drag_start", "win_minimize", "win_toggle_max", "win_close",
    "store_list", "store_detail", "store_install", "store_uninstall",
    "secrets_op",
    // the update check (signed-release check #294, automatic check after start #532, its state file #545) is
    // NATIVE-ONLY: no GitHub request, no state file on web; the automatic-check Settings row is not in the web
    // model (core settings Overlay::auto_updates) and ui/main.js updAutoStart returns before arming
    "update_check", "update_auto", "update_dismiss", "update_auto_get", "update_auto_set",
    // Agent access (MCP, develop #527) is NATIVE-ONLY: no server, socket, TCP listener, token or consent on web;
    // ui/agent.js installs nothing on web, so the Agent access core plugin and its page are absent
    "agent_get", "agent_set", "agent_revoke", "agent_activity", "agent_token_show",
    // Excalidraw "Allow network access" (develop #519) is an app-side grant behind a NATIVE consent: no web
    // equivalent, so the network stays off on web (ui/main.js passes no deps.net; the pane switch is disabled)
    "excal_net_get", "excal_net_set",
    // #485 move a non-note file / "Detect all file extensions": not on web yet (operator 12-13: separate follow-up)
    "move_file", "tree_extra_files",
    // 0.9.9 #577 intro screen (full-window vault picker): the recent-vault row menu (Reveal in file manager, Remove
    // from list, Rename vault folder) and dropping a folder onto it are desktop file-system / OS operations; on web
    // the picker never shows (showPicker returns on the pick_vault guard: the web Vault panel opens instead)
    "reveal_vault", "forget_vault", "rename_vault", "drop_vault",
    // goal wasm-wsm, found by the STRICT scripts/web-cmds-check.sh: the doc called these core|vault but the
    // web dispatcher had no arm (they fell to "not implemented on web yet"). Not trivial to port, so they are
    // classified to the truth; every UI caller already handles the rejection (RESULT.md of goal wasm-wsm).
    // (goal wasm-gaps ported the 8 vault CSS theme/snippet commands and paste_image to core: served on web now.)
    // source-mode highlighting (desktop srcmode.rs) and the language state (web: the shim owns the setting);
    // neither has a ui/ caller
    "highlight_blocks", "i18n_state",
    // audio/video slices and the restricted-vault media rename
    "media_read", "media_rename",
    // the intro-screen recent list: the picker never shows on web (pick_vault guard)
    "recent_vaults",
    // develop -> goal/wasm-rb merge (goal bases-p6, 2026-12-21): desktop commands added on develop since 0.9.9
    // that the web build does not serve yet. Every UI caller catches the rejection (or the feature is off):
    // Bases (P2..P5, behind the os-bases core-plugin toggle, default OFF; the P6 web backend ports these),
    "bases_cell", "bases_close", "bases_create", "bases_csv", "bases_csv_export", "bases_edit",
    "bases_filter_convert", "bases_filter_rows", "bases_formula_check", "bases_list", "bases_net_get",
    "bases_net_set", "bases_new_item", "bases_open", "bases_open_src", "bases_query", "bases_summary_preview",
    "bases_view_conf", "bases_warm",
    // #611 Make a copy / Show in system explorer / Open in default app, #626 explorer sort times (the explorer
    // falls back to name order), #606 Excalidraw export font, #634 PDF export (native save dialog)
    "copy_file", "file_reveal", "file_open_default", "explorer_times", "excal_font", "export_pdf",
    // Templates / Templater (desktop src/tpl + tplcmd.rs, not in crates/core yet)
    "tpl_list", "tpl_render", "tpl_apply_ops", "tpl_templater_import", "tpl_trigger",
];

/// Desktop lifecycle hooks / probes: on web they resolve with the value the
/// desktop returns when the feature is idle, so the UI boot path is unchanged.
pub const NOOP: &[&str] = &[
    "switch_show", "switch_ready", "boot_reveal", "boot_progress", "log_spans",
    "graph_renderer_pref", "type_probe", "smoke_css", "save_debounce_ms", "boot_notice",
    "home_dir", "font_families", "theme_seed_report", "vault_css_watch", "win_rect",
    "tab_removed", "quit_arm", "quit_ready", "zoom", "vb_probe", "nob_probe", "psg_probe",
    // 0.9.9 #409 test-only hook (desktop: OPENSIDIAN_MAC_CHROME=1): false on web = no html.os-mac class
    "mac_chrome_probe",
    // goal wasm-wsm: the zoom level the app STARTS at = the same idle value as `zoom` (the browser owns zoom)
    "zoom_get",
    // #643 the OS colour scheme the backend read (Linux portal): null on web = no answer, the media query decides
    "os_color_scheme",
];

pub const UNSUPPORTED_PREFIX: &str = "unsupported on web: ";

pub fn is_unsupported(cmd: &str) -> bool {
    UNSUPPORTED.contains(&cmd)
}

/// The idle value of a NOOP command (None = not a NOOP command).
pub fn noop(cmd: &str) -> Option<Value> {
    Some(match cmd {
        "log_spans" => json!(true),
        // graph_renderer_pref: no env override, WebGL allowed -> renderer chosen by the UI
        "graph_renderer_pref" => json!({"renderer": null, "security": null, "lose_ctx": false, "settle_trace": false}),
        "type_probe" | "nob_probe" | "psg_probe" | "mac_chrome_probe" => json!(false),
        "save_debounce_ms" => json!(250), // the desktop default (OPENSIDIAN_SAVE_MS unset)
        "home_dir" => json!("/"),
        "font_families" => json!([]),
        // no built-in theme files in OPFS: "" = the UI's own default look
        "theme_seed_report" => json!({"wrote": [], "kept": [], "failed": [], "default_theme": ""}),
        // the browser owns the window: report a plain, decorated, unmaximised one
        "win_rect" => json!({"x": 0.0, "y": 0.0, "w": 0.0, "h": 0.0, "max": false, "dec": true, "full": false, "tiled": false, "comp": true}),
        "zoom" | "zoom_get" => json!({"level": 0.0, "factor": 1.0, "clamped": false}),
        c if NOOP.contains(&c) => Value::Null,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classes_are_disjoint_and_complete() {
        assert_eq!(UNSUPPORTED.len(), 108); // 78 (as of the 0.9.9 merge + wasm-gaps) + 30 develop commands of the bases-p6 develop merge (19 bases, 6 file/export, 5 tpl); before: 65 + the four update commands of develop #532/#545 (native-only) + the four 0.9.9 intro-screen vault commands (#577) + 14 reclassified by goal wasm-wsm - 9 ported by goal wasm-gaps (themes/snippets 8, paste_image)
        assert_eq!(NOOP.len(), 25); // + os_color_scheme (#643, bases-p6 develop merge) + mac_chrome_probe (0.9.9 #409 test hook) + zoom_get (goal wasm-wsm)
        for c in UNSUPPORTED {
            assert!(!NOOP.contains(c), "{c} in both");
            assert!(noop(c).is_none());
        }
        for c in NOOP {
            assert!(noop(c).is_some(), "{c}");
        }
        assert_eq!(noop("save_debounce_ms"), Some(json!(250)));
        assert_eq!(noop("boot_progress"), Some(Value::Null));
    }
}
