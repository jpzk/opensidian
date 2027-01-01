// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-mode tools beyond search and read: links, problems, the change
//! feed, canvases, the workspace and ui intents, through `protocol::Server`.

mod common;

use common::{vault, Agent};
use opensidian_mcp_core::host::UiIntent;
use opensidian_mcp_core::paths::VaultPath;
use opensidian_mcp_core::policy::{Mode, Policy};
use serde_json::json;

fn excluding_private() -> Agent {
    let mut p = Policy::with_mode(Mode::Read);
    p.exclude.push(VaultPath::parse("Private").unwrap());
    Agent::with_policy(p, vault())
}

#[test]
fn note_links_resolves_outgoing_and_backlinks() {
    let h = vault().with("Notes/Ideas.md", "Look at [[Welcome]] and [[Nowhere]] and [plan](../Projects/Plan.md)\n");
    let mut a = Agent::new(Mode::Read, h);
    let r = a.ok("note_links", json!({"path": "Notes/Ideas.md"}));
    assert_eq!(r["complete"], true);
    let out = r["outgoing"].as_array().unwrap();
    assert_eq!(out.len(), 3);
    assert_eq!(out[0]["resolved_path"], "Welcome.md");
    assert_eq!(out[0]["line"], 1);
    assert_eq!(out[0]["from"], 8);
    assert_eq!(out[2]["resolved_path"], "Projects/Plan.md");
    assert_eq!(r["unresolved"][0]["target"], "Nowhere");
    assert_eq!(r["content_hash"], a.hash("Notes/Ideas.md"));
    let r = a.ok("note_links", json!({"path": "Welcome.md"}));
    assert_eq!(r["backlinks"], json!(["Notes/Ideas.md"]));
}

#[test]
fn note_links_hides_excluded_notes() {
    let h = vault().with("Notes/A.md", "see [[Diary]]\n").with("Private/Refs.md", "[[A]]\n");
    let mut p = Policy::with_mode(Mode::Read);
    p.exclude.push(VaultPath::parse("Private").unwrap());
    let mut a = Agent::with_policy(p, h);
    let r = a.ok("note_links", json!({"path": "Notes/A.md"}));
    assert!(!r.to_string().contains("Private"), "{r}");
    assert_eq!(r["unresolved"][0]["target"], "Diary");
    let e = a.err("note_links", json!({"path": "Private/Diary.md"}));
    assert!(e.contains("does not share"), "{e}");
}

#[test]
fn note_links_reports_warming_index() {
    let mut h = vault();
    h.index_complete = false;
    let mut a = Agent::new(Mode::Read, h);
    assert_eq!(a.ok("note_links", json!({"path": "Welcome.md"}))["complete"], false);
    assert_eq!(a.ok("vault_problems", json!({}))["complete"], false);
}

#[test]
fn vault_problems_finds_broken_links_frontmatter_and_canvas() {
    let h = vault()
        .with("Bad/Links.md", "ok [[Welcome]]\nbad [[Missing]]\n![[gone.png]]\n[x](https://example.com)\n")
        .with("Bad/Fm.md", "---\nnot a mapping\n---\nbody\n")
        .with("Bad/Broken.canvas", "{\"nodes\": [")
        .with("Bad/Dangling.canvas", r#"{"nodes":[{"id":"a","type":"text","text":"x","x":0,"y":0,"width":10,"height":10}],"edges":[{"id":"e","fromNode":"a","toNode":"zz"}]}"#);
    let mut a = Agent::new(Mode::Read, h);
    let r = a.ok("vault_problems", json!({"path": "Bad"}));
    let ps = r["problems"].as_array().unwrap();
    let kinds: Vec<(&str, &str)> = ps.iter().map(|p| (p["path"].as_str().unwrap(), p["kind"].as_str().unwrap())).collect();
    assert!(kinds.contains(&("Bad/Links.md", "broken_link")), "{r}");
    assert!(kinds.contains(&("Bad/Links.md", "broken_embed")), "{r}");
    assert!(kinds.contains(&("Bad/Fm.md", "frontmatter")), "{r}");
    assert!(kinds.contains(&("Bad/Broken.canvas", "canvas")), "{r}");
    assert!(kinds.contains(&("Bad/Dangling.canvas", "canvas")), "{r}");
    assert_eq!(ps.len(), 5, "{r}");
    let bl = ps.iter().find(|p| p["kind"] == "broken_link").unwrap();
    assert_eq!(bl["line"], 2);
    // one file only; a clean vault part has none
    let r = a.ok("vault_problems", json!({"path": "Welcome.md"}));
    assert_eq!(r["problems"], json!([]));
}

#[test]
fn vault_problems_skips_excluded_folders() {
    let mut a = excluding_private();
    a.host.edit_as("Private/Broken.md", "[[Nope]]", "user");
    let r = a.ok("vault_problems", json!({}));
    assert!(!r.to_string().contains("Private"), "{r}");
    let e = a.err("vault_problems", json!({"path": "Private"}));
    assert!(e.contains("does not share"), "{e}");
}

#[test]
fn vault_changes_reports_diffs_with_origin_and_cursor() {
    let mut a = Agent::new(Mode::Read, vault());
    let r = a.ok("vault_changes", json!({}));
    assert_eq!(r["changes"], json!([]));
    let c0 = r["next_cursor"].as_str().unwrap().to_string();
    a.host.edit_as("Welcome.md", "# Welcome\n\nHello there. See [[Plan]].\n\n## Next\n\nTodo #work\n", "user");
    a.host.edit_as("New.md", "fresh\n", "external");
    a.host.delete_as("Projects/Plan.md", "user");
    let raw = a.raw("vault_changes", json!({"cursor": c0}));
    // the diffs carry vault text: they come in a delimited data block
    let block = raw["content"][1]["text"].as_str().unwrap();
    assert!(block.starts_with("<<<vault-data ") && block.contains("there"), "{block}");
    let r = a.ok("vault_changes", json!({"cursor": c0}));
    let ch = r["changes"].as_array().unwrap();
    assert_eq!(ch.len(), 3);
    assert_eq!(ch[0]["path"], "Welcome.md");
    assert_eq!(ch[0]["kind"], "modified");
    assert_eq!(ch[0]["origin"]["kind"], "user");
    assert_eq!(ch[0]["content_hash"], a.hash("Welcome.md"));
    let d = &ch[0]["diff"][0];
    assert_eq!(d["deleted"], "world");
    assert_eq!(d["inserted"], "there");
    assert_eq!(d["line"], 3);
    assert_eq!(d["old_from"], 17);
    assert_eq!(ch[1]["kind"], "created");
    assert_eq!(ch[1]["origin"]["kind"], "external");
    assert_eq!(ch[2]["kind"], "deleted");
    let c1 = r["next_cursor"].as_str().unwrap().to_string();
    assert_eq!(a.ok("vault_changes", json!({"cursor": c1}))["changes"], json!([]));
    // path filter
    let r = a.ok("vault_changes", json!({"cursor": c0, "path": "New.md"}));
    assert_eq!(r["changes"].as_array().unwrap().len(), 1);
}

#[test]
fn vault_changes_hides_excluded_folders() {
    let mut a = excluding_private();
    let c = a.ok("vault_changes", json!({}))["next_cursor"].as_str().unwrap().to_string();
    a.host.edit_as("Private/Diary.md", "# Diary\n\nnew secret\n", "user");
    let r = a.ok("vault_changes", json!({"cursor": c}));
    assert_eq!(r["changes"], json!([]), "{r}");
    let e = a.err("vault_changes", json!({"cursor": c, "path": "Private"}));
    assert!(e.contains("does not share"), "{e}");
}

#[test]
fn canvas_read_outlines_with_file_hash() {
    let mut a = Agent::new(Mode::Read, vault());
    let raw = a.raw("canvas_read", json!({"path": "Boards/Map.canvas"}));
    let block = raw["content"][1]["text"].as_str().unwrap();
    assert!(block.contains("Start") && block.starts_with("<<<vault-data "), "{block}");
    let r = a.ok("canvas_read", json!({"path": "Boards/Map.canvas"}));
    assert_eq!(r["content_hash"], a.hash("Boards/Map.canvas"));
    assert_eq!(r["nodes"][0]["id"], "a");
    assert_eq!(r["nodes"][0]["text"], "Start");
    let r = a.ok("canvas_read", json!({"path": "Boards/Map.canvas", "detail": "full"}));
    assert_eq!(r["nodes"][0]["width"], 200);
    let e = a.err("canvas_read", json!({"path": "Welcome.md"}));
    assert!(e.contains("not a .canvas"), "{e}");
}

#[test]
fn canvas_read_region_clusters_the_rest() {
    let h = vault().with("Big.canvas", r#"{"nodes":[
        {"id":"a","type":"text","text":"A","x":0,"y":0,"width":100,"height":50},
        {"id":"b","type":"text","text":"B","x":5000,"y":5000,"width":100,"height":50}],"edges":[]}"#);
    let mut a = Agent::new(Mode::Read, h);
    let r = a.ok("canvas_read", json!({"path": "Big.canvas", "region": {"x": -10, "y": -10, "w": 500, "h": 500}}));
    assert_eq!(r["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(r["origin"], json!({"x": -10, "y": -10}));
    assert_eq!(r["clusters"][0]["count"], 1);
}

#[test]
fn workspace_state_counts_inbox_and_hides_excluded() {
    let mut a = excluding_private();
    a.host.workspace = json!({
        "active": {"path": "Private/Diary.md", "kind": "note"},
        "tabs": [{"path": "Private/Diary.md"}, {"path": "Welcome.md"}],
        "selection": {"from": 0, "to": 3, "text": "# D"},
        "viewport": null,
    });
    a.host.send_to_agent("s1", json!({"text": "look at this"}));
    let r = a.ok("workspace_state", json!({}));
    assert_eq!(r["inbox_waiting"], 1);
    assert_eq!(r["active"], json!({"excluded": true}));
    assert_eq!(r["tabs"], json!([{"path": "Welcome.md"}]));
    assert!(r["selection"].is_null());
    assert!(!r.to_string().contains("Diary"), "{r}");
}

#[test]
fn ui_show_sends_typed_intents() {
    let mut a = Agent::new(Mode::Read, vault());
    let r = a.ok("ui_show", json!({"view": "note", "path": "Welcome.md", "from": 0, "to": 9}));
    assert_eq!(r["shown"], true);
    a.ok("ui_show", json!({"view": "canvas", "path": "Boards/Map.canvas", "node_ids": ["a"]}));
    a.ok("ui_show", json!({"view": "search", "query": "world"}));
    a.ok("ui_show", json!({"view": "graph"}));
    a.host.ui_defer = Some("user is typing".into());
    let r = a.ok("ui_show", json!({"view": "local_graph", "path": "Welcome.md"}));
    assert_eq!(r["shown"], false);
    assert_eq!(r["deferred_reason"], "user is typing");
    assert_eq!(a.host.ui_log.len(), 5);
    assert_eq!(
        a.host.ui_log[0],
        UiIntent::Note { path: VaultPath::parse("Welcome.md").unwrap(), from: Some(0), to: Some(9), split: false }
    );
    assert_eq!(a.host.ui_log[3], UiIntent::Graph);
}

#[test]
fn ui_show_refuses_bad_targets() {
    let mut a = excluding_private();
    assert!(a.err("ui_show", json!({"view": "note", "path": "Private/Diary.md"})).contains("does not share"));
    assert!(a.err("ui_show", json!({"view": "note"})).contains("needs `path`"));
    assert!(a.err("ui_show", json!({"view": "note", "path": "Welcome.md", "from": 9999})).contains("past the end"));
    assert!(a.err("ui_show", json!({"view": "canvas", "path": "Welcome.md"})).contains("canvas path"));
    assert!(a.err("ui_show", json!({"view": "search"})).contains("query"));
    assert!(a.host.ui_log.is_empty());
}

#[test]
fn vault_changes_cursor_is_bound_to_the_session() {
    let h = vault();
    let tools = opensidian_mcp_core::exec::VaultTools::new();
    let mut a = Agent::join(Policy::with_mode(Mode::Read), h.clone(), tools.clone(), "s1");
    let mut b = Agent::join(Policy::with_mode(Mode::Read), h, tools, "s2");
    let ca = a.ok("vault_changes", json!({}))["next_cursor"].as_str().unwrap().to_string();
    // a cursor made up by the agent is refused, not read as a position
    for forged in ["0", "1", "18446744073709551615", "c0000"] {
        let e = a.err("vault_changes", json!({"cursor": forged}));
        assert!(e.contains("cursor"), "{forged}: {e}");
    }
    // another session's cursor is refused too
    let e = b.err("vault_changes", json!({"cursor": ca}));
    assert!(e.contains("cursor"), "{e}");
    // the session's own cursor still works
    assert_eq!(a.ok("vault_changes", json!({"cursor": ca}))["changes"], json!([]));
}

#[test]
fn vault_changes_never_returns_history_from_before_the_session() {
    let mut h = vault();
    h.edit_as("Welcome.md", "# Welcome\n\nold private words\n", "user");
    h.delete_as("Projects/Plan.md", "user");
    let mut a = Agent::new(Mode::Read, h);
    // no cursor the agent can send reaches back before its session
    let c = a.ok("vault_changes", json!({}))["next_cursor"].as_str().unwrap().to_string();
    for cur in [c.as_str(), "0", "1", "2"] {
        let r = a.call("vault_changes", json!({"cursor": cur}));
        assert!(!r.to_string().contains("old private"), "{cur}: {r}");
        assert!(!r.to_string().contains("Plan"), "{cur}: {r}");
    }
}

#[test]
fn vault_changes_hides_text_of_notes_moved_out_or_deleted_since() {
    let mut a = excluding_private();
    let c = a.ok("vault_changes", json!({}))["next_cursor"].as_str().unwrap().to_string();
    a.host.edit_as("Welcome.md", "# Welcome\n\nmoved secret\n", "user");
    a.host.move_as("Welcome.md", "Private/Welcome.md", "user");
    a.host.edit_as("Notes/Gone.md", "deleted secret\n", "user");
    a.host.delete_as("Notes/Gone.md", "user");
    let r = a.ok("vault_changes", json!({"cursor": c}));
    let s = r.to_string();
    assert!(!s.contains("secret"), "{r}");
    assert!(!s.contains("Private"), "{r}");
    let ch = r["changes"].as_array().unwrap();
    // each shows up once, as gone
    assert_eq!(ch.len(), 2, "{r}");
    assert_eq!((ch[0]["path"].as_str(), ch[0]["kind"].as_str()), (Some("Welcome.md"), Some("deleted")));
    assert_eq!((ch[1]["path"].as_str(), ch[1]["kind"].as_str()), (Some("Notes/Gone.md"), Some("deleted")));
    assert!(ch.iter().all(|c| c.get("diff").is_none()), "{r}");
}

#[test]
fn vault_changes_names_the_agent_of_a_direct_write_the_app_recorded() {
    // a direct write of another agent session (or one before a restart): the app's
    // history names the agent, the feed must not call it the user's
    let mut a = Agent::new(Mode::Read, vault());
    let c = a.ok("vault_changes", json!({}))["next_cursor"].as_str().unwrap().to_string();
    a.host.edit_as("Welcome.md", "# Welcome\n\nby the other agent\n", "agent:codex");
    let r = a.ok("vault_changes", json!({"cursor": c}));
    let ch = r["changes"].as_array().unwrap();
    assert_eq!(ch.len(), 1, "{r}");
    assert_eq!(ch[0]["origin"], json!({"kind": "agent", "client": "codex", "how": "direct"}), "{r}");
}
