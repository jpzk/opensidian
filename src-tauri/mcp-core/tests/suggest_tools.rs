// SPDX-License-Identifier: GPL-3.0-or-later
//! Suggest-mode tools through `protocol::Server`: every proposal leaves
//! the vault bytes alone; status and withdraw are per session.

mod common;

use common::{vault, Agent};
use opensidian_mcp_core::paths::VaultPath;
use opensidian_mcp_core::policy::{Mode, Policy};
use serde_json::json;

fn suggest() -> Agent {
    Agent::new(Mode::Suggest, vault())
}

#[test]
fn propose_edit_leaves_bytes_and_reports_anchors() {
    let mut a = suggest();
    let before = a.text("Welcome.md");
    let h = a.hash("Welcome.md");
    let r = a.ok(
        "note_propose_edit",
        json!({"path": "Welcome.md", "base_hash": h, "rationale": "friendlier",
               "hunks": [{"old_text": "Hello world.", "new_text": "Hello there.", "mode": "replace"},
                         {"new_text": "\nBye\n", "mode": "append"}]}),
    );
    assert_eq!(r["state"], "pending");
    assert_eq!(r["path"], "Welcome.md");
    assert_eq!(r["hunks"][0]["from"], 11);
    assert_eq!(r["hunks"][0]["line"], 3);
    assert_eq!(a.text("Welcome.md"), before, "a proposal never writes");
    assert!(a.host.snapshots.is_empty());
    let id = r["proposal_id"].as_str().unwrap().to_string();
    let s = a.ok("proposal_status", json!({"ids": [id]}));
    assert_eq!(s["proposals"][0]["hunks"][0]["proposed"], "Hello there.");
}

#[test]
fn propose_edit_refusals() {
    let mut a = suggest();
    let before = a.text("Welcome.md");
    let e = a.err(
        "note_propose_edit",
        json!({"path": "Welcome.md", "base_hash": "00", "rationale": "x",
               "hunks": [{"old_text": "Hello", "new_text": "Hi", "mode": "replace"}]}),
    );
    assert!(e.contains("base_hash"), "{e}");
    let h = a.hash("Welcome.md");
    let e = a.err(
        "note_propose_edit",
        json!({"path": "Welcome.md", "base_hash": h, "rationale": "x",
               "hunks": [{"old_text": "or", "new_text": "earth", "mode": "replace"}]}),
    );
    assert!(e.contains("matched 2 times"), "{e}");
    // overlapping a pending proposal
    a.ok("note_propose_edit", json!({"path": "Welcome.md", "base_hash": h, "rationale": "x",
        "hunks": [{"old_text": "Hello world.", "new_text": "Hi.", "mode": "replace"}]}));
    let e = a.err("note_propose_edit", json!({"path": "Welcome.md", "base_hash": h, "rationale": "y",
        "hunks": [{"old_text": "Hello", "new_text": "Hey", "mode": "replace"}]}));
    assert!(e.contains("overlaps"), "{e}");
    assert_eq!(a.text("Welcome.md"), before);
}

#[test]
fn suggest_tools_refused_in_read_mode() {
    let mut a = Agent::new(Mode::Read, vault());
    let h = a.hash("Welcome.md");
    let e = a.err("note_propose_edit", json!({"path": "Welcome.md", "base_hash": h, "rationale": "x",
        "hunks": [{"new_text": "x", "mode": "append"}]}));
    assert!(e.contains("Suggest"), "{e}");
    assert!(!a.tool_names().contains(&"note_propose_edit".to_string()));
}

#[test]
fn propose_create_and_existing_path() {
    let mut a = suggest();
    let r = a.ok("note_propose_create", json!({"path": "Notes/New.md", "content": "# New\n", "rationale": "start"}));
    assert_eq!(r["state"], "pending");
    assert!(a.host.text("Notes/New.md").is_none());
    let e = a.err("note_propose_create", json!({"path": "Welcome.md", "content": "x", "rationale": "r"}));
    assert!(e.contains("already exists"), "{e}");
    let e = a.err("note_propose_create", json!({"path": "Notes/New.md", "content": "y", "rationale": "r"}));
    assert!(e.contains("overlaps"), "{e}");
    let e = a.err("note_propose_create", json!({"path": "Notes/x.txt", "content": "y", "rationale": "r"}));
    assert!(e.contains(".md"), "{e}");
}

#[test]
fn propose_move_lists_rewrites_and_hides_excluded() {
    let h = vault().with("Private/Refs.md", "[[Plan]]\n");
    let mut p = Policy::with_mode(Mode::Suggest);
    p.exclude.push(VaultPath::parse("Private").unwrap());
    let mut a = Agent::with_policy(p, h);
    let r = a.ok("note_propose_move", json!({"path": "Projects/Plan.md", "to": "Archive/Plan.md", "rationale": "done"}));
    assert_eq!(r["state"], "pending");
    let rw = r["plan"]["rewrites"].as_array().unwrap();
    assert!(rw.iter().all(|w| !w["path"].as_str().unwrap().starts_with("Private/")));
    assert_eq!(r["plan"]["to"], "Archive/Plan.md");
    assert!(a.host.text("Projects/Plan.md").is_some());
    assert!(a.host.text("Archive/Plan.md").is_none());
    let e = a.err("note_propose_move", json!({"path": "Projects/Plan.md", "to": "Private/Plan.md", "rationale": "x"}));
    assert!(e.contains("does not share"), "{e}");
    let e = a.err("note_propose_move", json!({"path": "Projects/Plan.md", "rationale": "x"}));
    assert!(e.contains("trash"), "{e}");
    let r = a.ok("note_propose_move", json!({"path": "Welcome.md", "trash": true, "rationale": "old"}));
    assert_eq!(r["plan"]["to"], serde_json::Value::Null);
}

#[test]
fn propose_props_checks_and_keeps_bytes() {
    let mut a = suggest();
    let before = a.text("Projects/Plan.md");
    let h = a.hash("Projects/Plan.md");
    let r = a.ok("note_propose_props", json!({"path": "Projects/Plan.md", "base_hash": h, "rationale": "ship",
        "changes": [{"key": "status", "op": "set", "value_json": "\"done\""}]}));
    assert_eq!(r["state"], "pending");
    assert_eq!(r["content_hash"], h);
    assert_eq!(a.text("Projects/Plan.md"), before);
    let e = a.err("note_propose_props", json!({"path": "Projects/Plan.md", "base_hash": h, "rationale": "x",
        "changes": [{"key": "nope", "op": "remove"}]}));
    assert!(e.contains("nope"), "{e}");
    let e = a.err("note_propose_props", json!({"path": "Projects/Plan.md", "base_hash": "ab", "rationale": "x",
        "changes": [{"key": "status", "op": "remove"}]}));
    assert!(e.contains("base_hash"), "{e}");
}

#[test]
fn canvas_propose_returns_boxes_without_writing() {
    let mut a = suggest();
    let before = a.text("Boards/Map.canvas");
    let h = a.hash("Boards/Map.canvas");
    let r = a.ok("canvas_propose", json!({"path": "Boards/Map.canvas", "base_hash": h, "rationale": "next step",
        "ops": [{"kind": "add_text", "text": "Then", "near": "a", "side": "right"}]}));
    assert_eq!(r["state"], "pending");
    assert!(r["results"][0]["box"]["x"].as_i64().unwrap() >= 200);
    assert_eq!(a.text("Boards/Map.canvas"), before);
    // stale base: ops that still apply go through, broken ones are named
    let e = a.err("canvas_propose", json!({"path": "Boards/Map.canvas", "base_hash": "00", "rationale": "x",
        "ops": [{"kind": "delete", "id": "zz"}]}));
    assert!(e.contains("op 0"), "{e}");
    a.ok("canvas_propose", json!({"path": "Boards/Map.canvas", "base_hash": "00", "rationale": "x",
        "ops": [{"kind": "edit_text", "id": "a", "text": "Begin"}]}));
    let e = a.err("canvas_propose", json!({"path": "Boards/Map.canvas", "base_hash": h, "rationale": "x",
        "ops": [{"kind": "add_file", "file": "../x.md", "near": "a", "side": "below"}]}));
    assert!(e.contains("op 0"), "{e}");
}

/// #781: a comment is no proposal any more. The app keeps it (the tools are tested on the real
/// app host in src/mcp/comments_tests.rs); a host without comments says so and files nothing.
#[test]
fn note_comment_files_no_proposal() {
    let mut a = suggest();
    let before = a.text("Welcome.md");
    let h = a.hash("Welcome.md");
    let e = a.err("note_comment", json!({"path": "Welcome.md", "base_hash": h, "anchor_text": "Todo #work", "text": "Which todo?"}));
    assert!(e.contains("comments are not available"), "{e}");
    assert_eq!(a.text("Welcome.md"), before);
    assert_eq!(a.ok("proposal_status", json!({}))["proposals"], json!([]));
    let e = a.err("note_comment", json!({"path": "Welcome.md", "base_hash": h, "before": "x", "text": "?"}));
    assert!(e.contains("need `anchor_text`"), "{e}");
}

#[test]
fn status_and_withdraw_are_per_session() {
    let mut a = suggest();
    let r = a.ok("note_propose_create", json!({"path": "A.md", "content": "a", "rationale": "r"}));
    let id = r["proposal_id"].as_str().unwrap().to_string();
    let mut b = Agent::join(Policy::with_mode(Mode::Suggest), vault(), a.tools.clone(), "s2");
    let s = b.ok("proposal_status", json!({}));
    assert_eq!(s["proposals"], json!([]));
    let e = b.err("proposal_withdraw", json!({"id": id}));
    assert!(e.contains("no proposal"), "{e}");
    let s = a.ok("proposal_status", json!({"state": "pending"}));
    assert_eq!(s["proposals"].as_array().unwrap().len(), 1);
    let w = a.ok("proposal_withdraw", json!({"id": id}));
    assert_eq!(w["state"], "withdrawn");
    let e = a.err("proposal_withdraw", json!({"id": id}));
    assert!(e.contains("withdrawn"), "{e}");
    let s = a.ok("proposal_status", json!({"state": "withdrawn"}));
    assert_eq!(s["proposals"][0]["id"], id.as_str());
}

#[test]
fn status_pages_with_a_cursor() {
    let mut p = Policy::with_mode(Mode::Suggest);
    p.proposal_limit.max = 100;
    let mut a = Agent::with_policy(p, vault());
    for i in 0..55 {
        a.ok("note_propose_create", json!({"path": format!("N/{i}.md"), "content": "x", "rationale": "r"}));
    }
    let s = a.ok("proposal_status", json!({}));
    assert_eq!(s["proposals"].as_array().unwrap().len(), 50);
    let c = s["next_cursor"].as_str().unwrap().to_string();
    let s = a.ok("proposal_status", json!({"cursor": c}));
    assert_eq!(s["proposals"].as_array().unwrap().len(), 5);
    assert!(s.get("next_cursor").is_none());
}

#[test]
fn user_reject_reaches_status() {
    let mut a = suggest();
    let h = a.hash("Welcome.md");
    let r = a.ok("note_propose_edit", json!({"path": "Welcome.md", "base_hash": h, "rationale": "x",
        "hunks": [{"old_text": "Todo", "new_text": "Done", "mode": "replace"}]}));
    let id = r["proposal_id"].as_str().unwrap();
    let rev = r["revision"].as_u64().unwrap();
    a.tools.state().proposals.reject(id, rev, Some("not yet"), 5).unwrap();
    let s = a.ok("proposal_status", json!({"ids": [id]}));
    assert_eq!(s["proposals"][0]["state"], "rejected");
    assert_eq!(s["proposals"][0]["reason"], "not yet");
}
