// SPDX-License-Identifier: GPL-3.0-or-later
//! Limits for agent requests: claims (size, rate, how many wait), hunks
//! and canvas ops per call, canvas size, and the proposal store (open per
//! session, size per proposal, expiry).

mod common;

use common::{vault, Agent};
use opensidian_mcp_core::policy::{Mode, Policy, RateLimit};
use serde_json::{json, Value};

fn hex(i: usize) -> String {
    format!("{i:064x}")
}

fn claim(a: &mut Agent, i: usize) -> Value {
    a.call("provenance_claim", json!({"path": "Welcome.md", "content_hash": hex(i)}))
}

fn is_err(v: &Value) -> bool {
    v.get("isError").and_then(Value::as_bool) == Some(true) || v.get("error").is_some()
}

fn text_of(v: &Value) -> String {
    v.to_string()
}

#[test]
fn claim_note_and_ranges_are_capped() {
    let mut a = Agent::new(Mode::Read, vault());
    let h = a.hash("Welcome.md");
    let long = "n".repeat(201);
    let e = a.err("provenance_claim", json!({"path": "Welcome.md", "content_hash": h, "note": long}));
    assert!(e.contains("200"), "{e}");
    a.ok("provenance_claim", json!({"path": "Welcome.md", "content_hash": h, "note": "n".repeat(200)}));
    let ranges: Vec<Value> = (0..1025).map(|_| json!({"from": 0, "to": 1})).collect();
    let e = a.err("provenance_claim", json!({"path": "Welcome.md", "content_hash": h, "ranges": ranges}));
    assert!(e.contains("1024"), "{e}");
}

#[test]
fn claims_have_a_rate_budget_and_a_cap_on_waiting_ones() {
    let mut a = Agent::new(Mode::Read, vault());
    for i in 0..60 {
        let r = claim(&mut a, i);
        assert!(!is_err(&r), "claim {i}: {r}");
    }
    let r = claim(&mut a, 60);
    assert!(is_err(&r) && text_of(&r).contains("too many claims"), "{r}");
    // a minute later the rate allows more, but 64 may wait at once
    a.host.advance(60_001);
    for i in 61..65 {
        let r = claim(&mut a, i);
        assert!(!is_err(&r), "claim {i}: {r}");
    }
    let r = claim(&mut a, 65);
    assert!(is_err(&r) && text_of(&r).contains("still waiting"), "{r}");
    // once the window passed they expire and claiming works again
    a.host.advance(2 * 60 * 1000 + 1);
    let r = claim(&mut a, 66);
    assert!(!is_err(&r), "{r}");
}

#[test]
fn hunks_per_call_are_capped() {
    let mut a = Agent::new(Mode::Suggest, vault());
    let h = a.hash("Welcome.md");
    let many: Vec<Value> = (0..257).map(|_| json!({"mode": "append", "new_text": "x"})).collect();
    let e = a.err("note_propose_edit", json!({"path": "Welcome.md", "base_hash": h, "hunks": many, "rationale": "r"}));
    assert!(e.contains("at most 256 hunks"), "{e}");
    let mut a = Agent::new(Mode::Edit, vault());
    let many: Vec<Value> = (0..257).map(|_| json!({"mode": "append", "new_text": "x"})).collect();
    let before = a.text("Welcome.md");
    let e = a.err("note_edit", json!({"path": "Welcome.md", "base_hash": h, "hunks": many}));
    assert!(e.contains("at most 256 hunks"), "{e}");
    assert_eq!(a.text("Welcome.md"), before);
}

#[test]
fn canvas_ops_per_call_and_canvas_size_are_capped() {
    let mut a = Agent::new(Mode::Suggest, vault());
    let h = a.hash("Boards/Map.canvas");
    let ops: Vec<Value> = (0..257).map(|i| json!({"kind": "add_text", "text": format!("t{i}"), "near": "a", "side": "right"})).collect();
    let e = a.err("canvas_propose", json!({"path": "Boards/Map.canvas", "base_hash": h, "rationale": "r", "ops": ops}));
    assert!(e.contains("at most 256 ops"), "{e}");

    let nodes: Vec<Value> = (0..4097)
        .map(|i| json!({"id": format!("n{i}"), "type": "text", "text": "x", "x": i * 10, "y": 0, "width": 10, "height": 10}))
        .collect();
    let big = json!({"nodes": nodes, "edges": []}).to_string();
    let mut a = Agent::new(Mode::Suggest, vault().with("Boards/Big.canvas", &big));
    let e = a.err("canvas_read", json!({"path": "Boards/Big.canvas"}));
    assert!(e.contains("at most 4096"), "{e}");
}

fn unmetered() -> Agent {
    let mut p = Policy::with_mode(Mode::Suggest);
    p.proposal_limit = RateLimit::UNLIMITED;
    Agent::with_policy(p, vault())
}

#[test]
fn open_proposals_per_session_are_capped_and_expire() {
    let mut a = unmetered();
    for i in 0..200 {
        a.ok("note_propose_create", json!({"path": format!("New/{i}.md"), "content": "x", "rationale": "r"}));
    }
    let e = a.err("note_propose_create", json!({"path": "New/200.md", "content": "x", "rationale": "r"}));
    assert!(e.contains("still open"), "{e}");
    // nobody reviewed them for 91 days: they expire, the agent is told
    a.host.advance(91 * 24 * 3600 * 1000);
    a.ok("note_propose_create", json!({"path": "New/200.md", "content": "x", "rationale": "r"}));
    let s = a.ok("proposal_status", json!({"ids": ["p1"]}));
    assert!(s.to_string().contains("\"expired\""), "{s}");
}

#[test]
fn one_proposal_has_a_size_cap() {
    let mut a = unmetered();
    let e = a.err("note_propose_create", json!({"path": "Big.md", "content": "x".repeat(3 * 1024 * 1024), "rationale": "r"}));
    assert!(e.contains("bytes"), "{e}");
    assert!(!a.ok("proposal_status", json!({})).to_string().contains("Big.md"));
}
