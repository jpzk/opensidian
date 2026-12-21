// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* appcfg — rules for the MACHINE-scoped ui settings (desktop: ~/.opensidian.json;
   web: OPFS app/opensidian.json). The stores differ per front end; the value
   rules are shared here so a hand-edited file reads back the same everywhere. */

/// the stored theme mode: only "dark" / "light"; absent or junk = no choice (None)
pub fn theme_of(v: &serde_json::Value) -> Option<String> {
    match v.as_str() {
        Some(t @ ("dark" | "light")) => Some(t.to_string()),
        _ => None,
    }
}

/// a mode set_theme accepts (a typo would read back as "no choice")
/// (#643: "system" = Settings ▸ Base color scheme "Adapt to system", stored explicitly and read
/// back by theme_of as None, exactly like an absent key)
pub fn theme_ok(t: &str) -> bool {
    t == "dark" || t == "light" || t == "system"
}

/// ux-4: left sidebar width bounds
pub fn sidebar_w_clamp(w: u64) -> u64 {
    w.clamp(150, 600)
}

/// keep only well-formed entries (id -> [{modifiers:[str], key:str}]) so a
/// hand-edited config can never wedge the dispatcher; [] survives (= removed)
pub fn hotkeys_clean(map: serde_json::Value) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    if let Some(o) = map.as_object() {
        for (id, chords) in o {
            let Some(arr) = chords.as_array() else { continue };
            let ok: Vec<serde_json::Value> = arr
                .iter()
                .filter(|c| {
                    c["key"].as_str().map_or(false, |k| !k.is_empty())
                        && c["modifiers"].as_array().map_or(false, |m| m.iter().all(|x| x.is_string()))
                })
                .cloned()
                .collect();
            if ok.len() == arr.len() {
                out.insert(id.clone(), serde_json::Value::Array(ok));
            }
        }
    }
    serde_json::Value::Object(out)
}
