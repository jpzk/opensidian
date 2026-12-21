// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* goal graphparity — the graph view's Forces panel (docs/recon-graphpanel). Obsidian's
   file, Obsidian's keys: `<vault>/.obsidian/graph.json` holds centerStrength,
   repelStrength, linkStrength, linkDistance (numbers), close and collapse-forces
   (bools), next to keys we do not own (search, showTags, colorGroups, ...). goal ggkeep: `scale` (the
   graph zoom, a positive number) is ours too — stock writes it on every zoom and a fresh graph
   view opens at it (notes/stock.md of the ggkeep goal).
   Same rules as app.json: a MERGE into the parsed object (a stock-written file
   round-trips), an unparsable or non-object file is REFUSED rather than replaced,
   and the write goes through the vault dir fd (no-follow `.obsidian`, random temp,
   renameat). Only the six owned keys, each with its own type, are accepted. */
pub const GRAPH_REL: &str = ".obsidian/graph.json";
/// graph.json keys the graph-controls card writes (stock names, docs/recon-graphctx §8); any
/// other key is stock's / a plugin's and is refused, never written
pub const GRAPH_NUM_KEYS: [&str; 7] = [
    "centerStrength", "repelStrength", "linkStrength", "linkDistance",
    "textFadeMultiplier", "nodeSizeMultiplier", "lineSizeMultiplier",
];
pub const GRAPH_BOOL_KEYS: [&str; 10] = [
    "close", "collapse-filter", "collapse-color-groups", "collapse-display", "collapse-forces",
    "showTags", "showAttachments", "hideUnresolved", "showOrphans", "showArrow",
];
/// issue #603: the graph label font — OUR key in stock's graph.json, prefixed like appearance.json's
/// opensidianWindowCorners so it can never collide with a stock option. One font-family NAME;
/// "" / absent = Default (follow the interface font). Strict charset because the UI quotes the
/// value into ctx.font: nothing stored may close a string, end a declaration, open a block or
/// spell url(…) — quotes, ; { } ( ) \ < > and every control char are refused.
pub const GRAPH_FONT_KEY: &str = "opensidianGraphFont";
pub const GRAPH_FONT_MAX: usize = 200;
pub fn graph_font_ok(v: &serde_json::Value) -> bool {
    v.as_str().is_some_and(|s| {
        s.chars().count() <= GRAPH_FONT_MAX
            && s.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | ','))
    })
}
/// colorGroups (R§3.3): `[{query: string, color: {a: number, rgb: 24-bit int}}]`
pub fn graph_groups_ok(v: &serde_json::Value) -> bool {
    v.as_array().is_some_and(|a| {
        a.iter().all(|r| {
            r.get("query").is_some_and(|q| q.is_string())
                && r.get("color").is_some_and(|c| {
                    c.get("a").and_then(|x| x.as_f64()).is_some_and(f64::is_finite)
                        && c.get("rgb").and_then(|x| x.as_u64()).is_some_and(|x| x <= 0xff_ffff)
                })
        })
    })
}

/// the whole graph.json object from its body; absent / unparsable / not an object = {}
pub fn settings_of(body: Option<&str>) -> serde_json::Value {
    body.and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}))
}

/// every key of a set_graph_settings patch must be ours, with its own type
pub fn check_patch(patch: &serde_json::Value) -> Result<&serde_json::Map<String, serde_json::Value>, String> {
    let p = patch.as_object().ok_or("graph settings patch is not an object")?;
    for (k, val) in p {
        let ok = if GRAPH_NUM_KEYS.contains(&k.as_str()) {
            val.as_f64().is_some_and(f64::is_finite)
        } else if GRAPH_BOOL_KEYS.contains(&k.as_str()) {
            val.is_boolean()
        } else if k == "scale" {
            val.as_f64().is_some_and(|x| x.is_finite() && x > 0.0)
        } else if k == "search" {
            val.is_string()
        } else if k == "colorGroups" {
            graph_groups_ok(val)
        } else if k == GRAPH_FONT_KEY {
            graph_font_ok(val)
        } else {
            return Err(format!("graph.json: key {k:?} is not ours to write"));
        };
        if !ok {
            return Err(format!("graph.json: bad value for {k:?}"));
        }
    }
    Ok(p)
}

/// MERGE a checked patch into the current body ("" = absent): the new body, or
/// Err when the current file is not a JSON object (refused, never replaced)
pub fn merge_patch(cur: &str, patch: &serde_json::Value) -> Result<String, String> {
    let p = check_patch(patch)?;
    let mut v = if cur.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str::<serde_json::Value>(cur).map_err(|e| format!("graph.json is not JSON ({e}) — refusing to overwrite it"))?
    };
    let o = v.as_object_mut().ok_or("graph.json is not a JSON object — refusing to overwrite it")?;
    for (k, val) in p {
        o.insert(k.clone(), val.clone());
    }
    serde_json::to_string_pretty(&v).map_err(|e| e.to_string())
}
