// SPDX-License-Identifier: GPL-3.0-or-later
//! command_run, provenance_claim and agent_inbox_wait through
//! `protocol::Server`: allowlist enforcement, the claim matcher, and an
//! inbox that waits on the host's clock instead of sleeping.

mod common;

use common::{vault, Agent};
use opensidian_mcp_core::hunks::content_hash;
use opensidian_mcp_core::policy::{Mode, Policy};
use serde_json::json;

fn with_commands(mode: Mode, ids: &[&str]) -> Agent {
    let mut p = Policy::with_mode(mode);
    for id in ids {
        p.command_allowlist.insert((*id).to_string());
    }
    Agent::with_policy(p, vault())
}

#[test]
fn command_run_runs_only_allowlisted_ids() {
    let mut a = with_commands(Mode::Read, &["editor:toggle-bold"]);
    assert!(a.tool_names().contains(&"command_run".to_string()));
    let r = a.ok("command_run", json!({"id": "editor:toggle-bold"}));
    assert_eq!(r["ran"], true);
    assert_eq!(r["result"]["ran"], "editor:toggle-bold");
    assert_eq!(a.host.command_log, vec!["editor:toggle-bold".to_string()]);

    let e = a.err("command_run", json!({"id": "app:delete-file"}));
    assert!(e.contains("not on the allowlist"), "{e}");
    assert_eq!(a.host.command_log.len(), 1, "a refused id never reaches the host");
}

#[test]
fn command_run_absent_and_refused_without_allowlist() {
    let mut a = Agent::new(Mode::Edit, vault());
    assert!(!a.tool_names().contains(&"command_run".to_string()));
    let e = a.err("command_run", json!({"id": "editor:toggle-bold"}));
    assert!(e.contains("allowlist"), "{e}");
    assert!(a.host.command_log.is_empty());
}

#[test]
fn command_run_host_refusal_is_an_error() {
    let mut a = with_commands(Mode::Suggest, &["graph:open"]);
    a.host.command_refuse.push("graph:open".into());
    let e = a.err("command_run", json!({"id": "graph:open"}));
    assert!(e.contains("not available"), "{e}");
}

#[test]
fn claim_after_change_matches_now() {
    let mut a = Agent::new(Mode::Suggest, vault());
    a.ok("note_read", json!({"path": "Welcome.md"}));
    let new = format!("{}Agent line\n", a.text("Welcome.md"));
    a.host.edit_as("Welcome.md", &new, "external");
    let r = a.ok("provenance_claim", json!({"path": "Welcome.md", "content_hash": content_hash(&new), "note": "refactor"}));
    assert_eq!(r["status"], "matched");
    assert!(r["claim_id"].as_str().unwrap().starts_with('c'));
    let o = a.ok("note_read", json!({"path": "Welcome.md"}));
    let claimed = o["origins"]["agent_claimed"].as_f64().unwrap();
    assert!(claimed > 0.0 && claimed < 1.0, "{o}");
}

#[test]
fn claim_before_change_waits_then_matches() {
    let mut a = Agent::new(Mode::Suggest, vault());
    a.ok("note_read", json!({"path": "Welcome.md"}));
    let new = format!("{}More\n", a.text("Welcome.md"));
    let r = a.ok("provenance_claim", json!({"path": "Welcome.md", "content_hash": content_hash(&new)}));
    assert_eq!(r["status"], "pending");
    a.host.edit_as("Welcome.md", &new, "external");
    let o = a.ok("note_read", json!({"path": "Welcome.md"}));
    assert!(o["origins"]["agent_claimed"].as_f64().unwrap() > 0.0, "{o}");
    assert_eq!(o["origins"]["external"], 0.0);
}

#[test]
fn claim_never_relabels_other_hashes_and_checks_input() {
    let mut a = Agent::new(Mode::Suggest, vault());
    a.ok("note_read", json!({"path": "Welcome.md"}));
    let r = a.ok("provenance_claim", json!({"path": "Welcome.md", "content_hash": content_hash("something else")}));
    assert_eq!(r["status"], "pending");
    a.host.edit_as("Welcome.md", "# Welcome\n\nchanged\n", "external");
    let o = a.ok("note_read", json!({"path": "Welcome.md"}));
    assert_eq!(o["origins"]["agent_claimed"], 0.0);

    let e = a.err("provenance_claim", json!({"path": "Welcome.md", "content_hash": "abc"}));
    assert!(e.contains("sha256"), "{e}");
    let h = a.hash("Welcome.md");
    let e = a.err("provenance_claim", json!({"path": "Welcome.md", "content_hash": h, "ranges": [{"from": 5, "to": 2}]}));
    assert!(e.contains("from <= to"), "{e}");
    let e = a.err("provenance_claim", json!({"path": "Welcome.md", "content_hash": h, "ranges": [{"from": 0, "to": 9999}]}));
    assert!(e.contains("past the end"), "{e}");
}

#[test]
fn claim_in_excluded_folder_is_refused() {
    let mut p = Policy::with_mode(Mode::Suggest);
    p.exclude.push(opensidian_mcp_core::paths::VaultPath::parse("Private").unwrap());
    let mut a = Agent::with_policy(p, vault());
    let h = a.hash("Private/Diary.md");
    let e = a.err("provenance_claim", json!({"path": "Private/Diary.md", "content_hash": h}));
    assert!(e.contains("does not share"), "{e}");
}

#[test]
fn inbox_times_out_on_the_injected_clock() {
    let mut a = Agent::new(Mode::Read, vault());
    let t0 = a.host.clock_ms;
    let r = a.ok("agent_inbox_wait", json!({"timeout_s": 5}));
    assert_eq!(r["timed_out"], true);
    assert_eq!(r["items"], json!([]));
    assert_eq!(a.host.clock_ms - t0, 5_000);
    assert_eq!(a.host.waited_ms, 5_000);
}

#[test]
fn inbox_timeout_is_capped_at_30s() {
    let mut a = Agent::new(Mode::Read, vault());
    // the schema says maximum 30: larger values are rejected up front
    let e = a.err("agent_inbox_wait", json!({"timeout_s": 600}));
    assert!(e.contains("timeout_s"), "{e}");
    let r = a.ok("agent_inbox_wait", json!({"timeout_s": 30}));
    assert_eq!(r["timed_out"], true);
    assert_eq!(a.host.waited_ms, 30_000);
}

#[test]
fn inbox_returns_sent_items_at_once() {
    let mut a = Agent::new(Mode::Read, vault());
    a.host.send_to_agent("s1", json!({"path": "Welcome.md", "text": "Hello world."}));
    a.host.send_to_agent("other", json!({"text": "not for s1"}));
    let r = a.raw("agent_inbox_wait", json!({"timeout_s": 10}));
    let sc = &r["structuredContent"];
    assert_eq!(sc["timed_out"], false);
    assert_eq!(sc["items"].as_array().unwrap().len(), 1);
    assert_eq!(sc["items"][0]["kind"], "sent");
    assert_eq!(sc["items"][0]["text"], "Hello world.");
    assert_eq!(a.host.waited_ms, 0, "no waiting when something is queued");
    // the user's text travels in a data block
    let blocks = r["content"].as_array().unwrap();
    assert_eq!(blocks.len(), 2);
    assert!(blocks[1]["text"].as_str().unwrap().contains("<<<vault-data"));
    // taken once
    let r = a.ok("agent_inbox_wait", json!({"timeout_s": 0}));
    assert_eq!(r["timed_out"], true);
}

#[test]
fn inbox_wakes_when_an_item_arrives_mid_wait() {
    let mut a = Agent::new(Mode::Read, vault());
    let at = a.host.clock_ms + 7_000;
    a.host.scheduled_inbox.push((at, "s1".into(), json!({"text": "later"})));
    let r = a.ok("agent_inbox_wait", json!({"timeout_s": 20}));
    assert_eq!(r["timed_out"], false);
    assert_eq!(r["items"][0]["text"], "later");
    assert_eq!(a.host.waited_ms, 7_000);
}

#[test]
fn inbox_returns_outcome_after_user_reject() {
    let mut a = Agent::new(Mode::Suggest, vault());
    let h = a.hash("Welcome.md");
    let r = a.ok("note_propose_edit", json!({"path": "Welcome.md", "base_hash": h, "rationale": "x",
        "hunks": [{"old_text": "Todo", "new_text": "Done", "mode": "replace"}]}));
    let id = r["proposal_id"].as_str().unwrap().to_string();
    let rev = r["revision"].as_u64().unwrap();
    let ws = a.ok("workspace_state", json!({}));
    assert_eq!(ws["inbox_waiting"], 0);
    a.tools.state().proposals.reject(&id, rev, Some("not yet"), 5).unwrap();
    let ws = a.ok("workspace_state", json!({}));
    assert_eq!(ws["inbox_waiting"], 1);
    let r = a.ok("agent_inbox_wait", json!({"timeout_s": 30}));
    assert_eq!(r["timed_out"], false);
    let items = r["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["kind"], "outcome");
    assert_eq!(items[0]["id"], id.as_str());
    assert_eq!(items[0]["state"], "rejected");
    assert_eq!(items[0]["reason"], "not yet");
    assert_eq!(a.host.waited_ms, 0);
    // outcomes are per session: a second session sees nothing
    let mut b = Agent::join(Policy::with_mode(Mode::Suggest), a.host.clone(), a.tools.clone(), "s2");
    let r = b.ok("agent_inbox_wait", json!({"timeout_s": 1}));
    assert_eq!(r["timed_out"], true);
}
