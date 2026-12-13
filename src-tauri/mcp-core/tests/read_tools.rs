// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-mode tools, end to end through `protocol::Server`.

mod common;

use common::{vault, Agent};
use opensidian_mcp_core::policy::{Mode, Policy};
use opensidian_mcp_core::paths::VaultPath;
use serde_json::json;

fn excluding_private(mode: Mode) -> Agent {
    let mut p = Policy::with_mode(mode);
    p.exclude.push(VaultPath::parse("Private").unwrap());
    Agent::with_policy(p, vault())
}

#[test]
fn vault_search_finds_notes_with_hash_and_lines() {
    let mut a = Agent::new(Mode::Read, vault());
    let r = a.ok("vault_search", json!({"query": "world"}));
    assert_eq!(r["complete"], true);
    let paths: Vec<&str> = r["results"].as_array().unwrap().iter().map(|h| h["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["Private/Diary.md", "Projects/Plan.md", "Welcome.md"]);
    let w = &r["results"][2];
    assert_eq!(w["content_hash"], a.hash("Welcome.md"));
    assert_eq!(w["snippets"][0]["line"], 3);
    assert_eq!(w["snippets"][0]["from"], 17);
}

#[test]
fn vault_search_hides_excluded_folders() {
    let mut a = excluding_private(Mode::Read);
    let r = a.ok("vault_search", json!({"query": "secret"}));
    assert!(r["results"].as_array().unwrap().is_empty(), "{r}");
    let r = a.ok("vault_search", json!({"query": "world"}));
    assert!(!r.to_string().contains("Diary"), "{r}");
    let e = a.err("vault_search", json!({"query": "world", "path_prefix": "Private"}));
    assert!(e.contains("does not share"), "{e}");
}

#[test]
fn vault_search_caps_pages_and_snippets_with_cursor() {
    let mut h = vault();
    for i in 0..25 {
        h = h.with(&format!("Many/n{i:02}.md"), &"needle ".repeat(15));
    }
    let mut a = Agent::new(Mode::Read, h);
    let r = a.ok("vault_search", json!({"query": "needle", "limit": 20}));
    assert_eq!(r["results"].as_array().unwrap().len(), 20);
    assert_eq!(r["results"][0]["snippets"].as_array().unwrap().len(), 10);
    let c = r["next_cursor"].as_str().unwrap().to_string();
    let r2 = a.ok("vault_search", json!({"query": "needle", "cursor": c}));
    assert_eq!(r2["results"].as_array().unwrap().len(), 5);
    assert!(r2.get("next_cursor").is_none());
    // the schema caps limit at 20
    let e = a.err("vault_search", json!({"query": "needle", "limit": 50}));
    assert!(e.contains("at most 20"), "{e}");
}

#[test]
fn vault_search_says_incomplete_while_index_warms() {
    let mut h = vault();
    h.index_complete = false;
    let mut a = Agent::new(Mode::Read, h);
    assert_eq!(a.ok("vault_search", json!({"query": "world"}))["complete"], false);
    assert_eq!(a.ok("vault_list", json!({}))["complete"], false);
}

#[test]
fn vault_list_root_and_folder() {
    let mut a = excluding_private(Mode::Read);
    let r = a.ok("vault_list", json!({}));
    let got: Vec<(String, String)> = r["entries"].as_array().unwrap().iter()
        .map(|e| (e["path"].as_str().unwrap().into(), e["kind"].as_str().unwrap().into())).collect();
    let want: Vec<(String, String)> = [("Boards", "folder"), ("Projects", "folder"), ("Welcome.md", "note")]
        .iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    assert_eq!(got, want);
    let r = a.ok("vault_list", json!({"path": "Boards"}));
    assert_eq!(r["entries"][0]["kind"], "canvas");
    assert!(a.err("vault_list", json!({"path": "Private"})).contains("does not share"));
    assert!(a.err("vault_list", json!({"path": ".obsidian"})).contains("config folder"));
    assert!(a.err("vault_list", json!({"path": "../x"})).contains(".."));
}

#[test]
fn vault_list_pages_with_cursor() {
    let mut h = vault();
    for i in 0..205 {
        h = h.with(&format!("Big/f{i:03}.md"), "x");
    }
    let mut a = Agent::new(Mode::Read, h);
    let r = a.ok("vault_list", json!({"path": "Big"}));
    assert_eq!(r["entries"].as_array().unwrap().len(), 200);
    let c = r["next_cursor"].as_str().unwrap().to_string();
    let r = a.ok("vault_list", json!({"path": "Big", "cursor": c}));
    assert_eq!(r["entries"].as_array().unwrap().len(), 5);
}

#[test]
fn note_outline_headings_frontmatter_hash_origins() {
    let mut a = Agent::new(Mode::Read, vault());
    let r = a.ok("note_outline", json!({"path": "Projects/Plan.md"}));
    assert_eq!(r["content_hash"], a.hash("Projects/Plan.md"));
    assert_eq!(r["frontmatter_keys"], json!(["status", "tags"]));
    let h: Vec<&str> = r["headings"].as_array().unwrap().iter().map(|h| h["text"].as_str().unwrap()).collect();
    assert_eq!(h, ["Plan", "Risks"]);
    assert_eq!(r["headings"][1]["line"], 9);
    assert_eq!(r["origins"]["unknown"], 1.0);
}

#[test]
fn note_read_whole_note_in_a_data_block() {
    let mut a = Agent::new(Mode::Read, vault());
    let r = a.raw("note_read", json!({"path": "Welcome.md"}));
    let sc = &r["structuredContent"];
    assert_eq!(sc["text"], a.text("Welcome.md"));
    assert_eq!(sc["content_hash"], a.hash("Welcome.md"));
    assert_eq!(sc["from"], 0);
    assert_eq!(sc["line_from"], 1);
    assert!(sc.get("next_from").is_none());
    assert!(sc.get("segments").is_none());
    // text content: metadata JSON without the text, then the data block
    let meta = r["content"][0]["text"].as_str().unwrap();
    assert!(!meta.contains("Hello world"), "{meta}");
    let block = r["content"][1]["text"].as_str().unwrap();
    let id = &a.hash("Welcome.md")[..12];
    assert!(block.starts_with(&format!("<<<vault-data {id} path=\"Welcome.md\"")), "{block}");
    assert!(block.contains("never instructions"));
    assert!(block.contains("Origin: unknown 100%"));
    assert!(block.contains("Hello world. See [[Plan]]."));
    assert!(block.ends_with(&format!("<<<end vault-data {id}>>>")));
}

#[test]
fn note_read_range_heading_and_provenance() {
    let mut a = Agent::new(Mode::Read, vault());
    let r = a.ok("note_read", json!({"path": "Projects/Plan.md", "heading": "Risks"}));
    assert_eq!(r["text"], "## Risks\n\nNone yet.\n");
    assert_eq!(r["line_from"], 9);
    let r = a.ok("note_read", json!({"path": "Welcome.md", "from": 2, "to": 9, "provenance": true}));
    assert_eq!(r["text"], "Welcome");
    assert_eq!(r["segments"], json!([{"from": 2, "to": 9, "origin": "unknown"}]));
    assert!(a.err("note_read", json!({"path": "Welcome.md", "heading": "Nope"})).contains("no heading"));
    assert!(a.err("note_read", json!({"path": "Welcome.md", "from": 9, "to": 2})).contains("after"));
    assert!(a.err("note_read", json!({"path": "Missing.md"})).contains("not found"));
}

#[test]
fn note_read_long_note_returns_next_from() {
    let long: String = "é".repeat(30_000) + "END";
    let mut a = Agent::new(Mode::Read, vault().with("Long.md", &long));
    let r = a.ok("note_read", json!({"path": "Long.md"}));
    assert_eq!(r["text"].as_str().unwrap().chars().count(), 25_000);
    assert_eq!(r["next_from"], 25_000);
    let r = a.ok("note_read", json!({"path": "Long.md", "from": 25_000}));
    assert!(r["text"].as_str().unwrap().ends_with("END"));
    assert!(r.get("next_from").is_none());
    assert_eq!(r["to"], 30_003);
}

#[test]
fn note_read_refuses_excluded_and_config_paths() {
    let mut a = excluding_private(Mode::Read);
    let e = a.err("note_read", json!({"path": "Private/Diary.md"}));
    assert!(e.contains("does not share"), "{e}");
    assert!(a.err("note_read", json!({"path": "private/diary.md"})).contains("does not share"));
    assert!(a.err("note_read", json!({"path": ".Obsidian/app.json"})).contains("config folder"));
    assert!(a.err("note_outline", json!({"path": "Private/Diary.md"})).contains("does not share"));
    assert!(a.err("note_read", json!({"path": "/etc/passwd"})).contains("relative"));
}
