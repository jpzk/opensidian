// SPDX-License-Identifier: GPL-3.0-or-later
//! Edit-mode tools through `protocol::Server`: direct writes check the
//! base hash, take a recovery snapshot first and label the written text
//! `agent`/direct.

mod common;

use common::{vault, Agent};
use opensidian_mcp_core::paths::VaultPath;
use opensidian_mcp_core::policy::{Mode, Policy};
use serde_json::json;

fn edit() -> Agent {
    let mut p = Policy::with_mode(Mode::Edit);
    p.exclude.push(VaultPath::parse("Private").unwrap());
    Agent::with_policy(p, vault())
}

#[test]
fn note_edit_writes_snapshots_and_labels_agent() {
    let mut a = edit();
    let c0 = a.ok("vault_changes", json!({}))["next_cursor"].clone();
    let before = a.text("Welcome.md");
    let h = a.hash("Welcome.md");
    let r = a.ok(
        "note_edit",
        json!({"path": "Welcome.md", "base_hash": h,
               "hunks": [{"old_text": "Hello world.", "new_text": "Hello there.", "mode": "replace"}]}),
    );
    let after = a.text("Welcome.md");
    assert_eq!(after, before.replace("Hello world.", "Hello there."));
    assert_eq!(r["content_hash"], a.hash("Welcome.md"));
    assert_eq!(r["changed"][0]["from"], 11);
    assert_eq!(r["changed"][0]["to"], 23);
    assert_eq!(r["changed"][0]["line"], 3);
    // the snapshot holds the text before the write
    assert_eq!(a.host.snapshots.len(), 1);
    assert_eq!(a.host.snapshots[0].0.as_string(), "Welcome.md");
    assert_eq!(a.host.snapshots[0].1, before);
    // the written code points are agent, the rest still unknown
    let o = a.ok("note_outline", json!({"path": "Welcome.md"}));
    let agent = o["origins"]["agent"].as_f64().unwrap();
    assert!(agent > 0.0 && agent < 1.0, "{o}");
    // the change feed shows the write as a direct agent edit
    let c = a.ok("vault_changes", json!({"cursor": c0}));
    let last = c["changes"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["path"], "Welcome.md");
    assert_eq!(last["origin"]["kind"], "agent");
    assert_eq!(last["origin"]["how"], "direct");
    assert_eq!(last["origin"]["client"], "claude-code");
}

#[test]
fn note_edit_stale_base_hash_refused_bytes_unchanged() {
    let mut a = edit();
    let before = a.text("Welcome.md");
    let e = a.err(
        "note_edit",
        json!({"path": "Welcome.md", "base_hash": "0000",
               "hunks": [{"old_text": "Hello world.", "new_text": "Hello there.", "mode": "replace"}]}),
    );
    assert!(e.to_lowercase().contains("hash"), "{e}");
    assert_eq!(a.text("Welcome.md"), before);
    assert!(a.host.snapshots.is_empty());
    // ambiguous / missing anchors are refused the same way
    let h = a.hash("Welcome.md");
    let e = a.err(
        "note_edit",
        json!({"path": "Welcome.md", "base_hash": h,
               "hunks": [{"old_text": "nowhere", "new_text": "x", "mode": "replace"}]}),
    );
    assert!(e.contains("invalid"), "{e}");
    assert_eq!(a.text("Welcome.md"), before);
}

#[test]
fn edit_tools_refused_below_edit_mode_naming_edit() {
    let mut a = Agent::new(Mode::Suggest, vault());
    let before = a.text("Welcome.md");
    let h = a.hash("Welcome.md");
    let e = a.err(
        "note_edit",
        json!({"path": "Welcome.md", "base_hash": h,
               "hunks": [{"old_text": "Hello", "new_text": "Hi", "mode": "replace"}]}),
    );
    assert!(e.contains("Edit"), "{e}");
    assert_eq!(a.text("Welcome.md"), before);
    assert!(!a.tool_names().contains(&"note_create".to_string()));
    let e = a.err("note_create", json!({"path": "X.md", "content": "x"}));
    assert!(e.contains("Edit"), "{e}");
    assert!(a.host.text("X.md").is_none());
}

#[test]
fn note_edit_turns_overrun_proposal_into_conflict() {
    let mut a = edit();
    let h = a.hash("Welcome.md");
    let p = a.ok(
        "note_propose_edit",
        json!({"path": "Welcome.md", "base_hash": h, "rationale": "r",
               "hunks": [{"old_text": "Todo #work", "new_text": "Done", "mode": "replace"}]}),
    );
    let id = p["proposal_id"].as_str().unwrap().to_string();
    a.ok(
        "note_edit",
        json!({"path": "Welcome.md", "base_hash": h,
               "hunks": [{"old_text": "Todo #work", "new_text": "Later", "mode": "replace"}]}),
    );
    let s = a.ok("proposal_status", json!({"ids": [id]}));
    assert_eq!(s["proposals"][0]["state"], "conflict");
}

#[test]
fn note_create_writes_new_note_as_agent() {
    let mut a = edit();
    let r = a.ok("note_create", json!({"path": "Inbox/Idea.md", "content": "# Idea\n\nSoon.\n"}));
    assert_eq!(a.text("Inbox/Idea.md"), "# Idea\n\nSoon.\n");
    assert_eq!(r["content_hash"], a.hash("Inbox/Idea.md"));
    assert_eq!(r["path"], "Inbox/Idea.md");
    let o = a.ok("note_outline", json!({"path": "Inbox/Idea.md"}));
    assert_eq!(o["origins"]["agent"], 1.0);
    let e = a.err("note_create", json!({"path": "Welcome.md", "content": "x"}));
    assert!(e.contains("exists"), "{e}");
    let e = a.err("note_create", json!({"path": "Private/New.md", "content": "x"}));
    assert!(a.host.text("Private/New.md").is_none(), "{e}");
    a.err("note_create", json!({"path": "Data.json", "content": "{}"}));
}

#[test]
fn canvas_edit_writes_ops_and_checks_base() {
    let mut a = edit();
    let h = a.hash("Boards/Map.canvas");
    let r = a.ok("canvas_edit", json!({"path": "Boards/Map.canvas", "base_hash": h,
        "ops": [{"kind": "add_text", "text": "Then", "near": "a", "side": "right"}]}));
    let text = a.text("Boards/Map.canvas");
    assert!(text.contains("Then"), "{text}");
    assert_eq!(r["content_hash"], a.hash("Boards/Map.canvas"));
    assert!(r["changed"][0]["box"]["x"].as_i64().unwrap() >= 200, "{r}");
    assert_eq!(a.host.snapshots.len(), 1);
    // the reply's hash is the new base
    let h2 = r["content_hash"].as_str().unwrap().to_string();
    a.ok("canvas_edit", json!({"path": "Boards/Map.canvas", "base_hash": h2,
        "ops": [{"kind": "edit_text", "id": "a", "text": "Begin"}]}));
    assert!(a.text("Boards/Map.canvas").contains("Begin"));
    // stale base with an op that no longer applies: refused, bytes kept
    let before = a.text("Boards/Map.canvas");
    let e = a.err("canvas_edit", json!({"path": "Boards/Map.canvas", "base_hash": h,
        "ops": [{"kind": "delete", "id": "zz"}]}));
    assert!(e.contains("op 0"), "{e}");
    assert_eq!(a.text("Boards/Map.canvas"), before);
    a.err("canvas_edit", json!({"path": "Welcome.md", "base_hash": h, "ops": []}));
}
