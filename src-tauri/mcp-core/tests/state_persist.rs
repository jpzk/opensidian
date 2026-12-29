// SPDX-License-Identifier: GPL-3.0-or-later
//! The vault state survives a restart: `VaultState::to_json` /
//! `from_json` keep the proposal store and the provenance overlays, and a
//! saved overlay is trusted only for the exact text it describes.

mod common;

use common::{vault, Agent};
use opensidian_mcp_core::exec::{VaultState, VaultTools};
use opensidian_mcp_core::paths::VaultPath;
use opensidian_mcp_core::policy::{Mode, Policy};
use serde_json::{json, Value};

/// Write, serialise through a string (as the app's file would), read back.
fn restart(tools: &VaultTools) -> VaultTools {
    let saved = tools.state().to_json().to_string();
    let v: Value = serde_json::from_str(&saved).unwrap();
    VaultTools::with_state(VaultState::from_json(&v).expect("state loads"))
}

#[test]
fn proposals_and_overlays_survive_a_restart() {
    let mut a = Agent::new(Mode::Edit, vault());
    a.ok("note_create", json!({"path": "Inbox/Idea.md", "content": "# Idea\n\nSoon.\n"}));
    let h = a.hash("Welcome.md");
    let r = a.ok("note_propose_edit", json!({"path": "Welcome.md", "base_hash": h, "rationale": "r",
        "hunks": [{"old_text": "Hello world.", "new_text": "Hello there.", "mode": "replace"}]}));
    let id = r["proposal_id"].as_str().unwrap().to_string();

    let tools = restart(&a.tools);
    let mut b = Agent::join(Policy::with_mode(Mode::Edit), a.host.clone(), tools, "s1");
    let s = b.ok("proposal_status", json!({"ids": [id]}));
    assert_eq!(s["proposals"][0]["state"], "pending", "{s}");
    assert_eq!(s["proposals"][0]["hunks"][0]["proposed"], "Hello there.");
    let r = b.ok("note_read", json!({"path": "Inbox/Idea.md", "provenance": true}));
    assert_eq!(r["segments"][0]["origin"], "agent", "{r}");
    // the next proposal id continues, it does not reuse p1
    let h = b.hash("Projects/Plan.md");
    let r = b.ok("note_propose_edit", json!({"path": "Projects/Plan.md", "base_hash": h, "rationale": "r",
        "hunks": [{"new_text": "\nMore\n", "mode": "append"}]}));
    assert_ne!(r["proposal_id"].as_str().unwrap(), id);
}

#[test]
fn a_stale_overlay_is_not_trusted() {
    let mut a = Agent::new(Mode::Edit, vault());
    a.ok("note_create", json!({"path": "Inbox/Idea.md", "content": "# Idea\n\nSoon.\n"}));
    let tools = restart(&a.tools);
    // changed on disk while the app was closed
    let mut host = a.host.clone();
    host.files.insert(VaultPath::parse("Inbox/Idea.md").unwrap(), "# Idea\n\nLater.\n".into());
    let mut b = Agent::join(Policy::with_mode(Mode::Edit), host, tools, "s1");
    let r = b.ok("note_read", json!({"path": "Inbox/Idea.md", "provenance": true}));
    assert_eq!(r["segments"], json!([{"from": 0, "to": 15, "origin": "unknown"}]), "{r}");
}

#[test]
fn bad_state_files_are_refused_or_skipped() {
    assert!(VaultState::from_json(&json!({"version": 99})).is_err());
    assert!(VaultState::from_json(&json!({"version": 1, "proposals": {"version": 99}, "notes": []})).is_err());
    let empty = VaultState::default().to_json();
    let mut v = empty.clone();
    v["notes"] = json!([{"path": "../x.md", "overlay": {}}, {"path": "a.md", "overlay": {"version": 99}}]);
    let st = VaultState::from_json(&v).expect("bad overlays are skipped, not fatal");
    assert_eq!(st.to_json(), empty);
}
