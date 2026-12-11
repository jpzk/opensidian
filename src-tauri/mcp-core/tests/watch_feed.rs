// SPDX-License-Identifier: GPL-3.0-or-later
//! The app's file watcher feeds outside changes into the vault state
//! (`VaultState::observe_external`, design §11.6 / §11.9): a note no tool
//! has touched yet still gets a baseline, so only the changed code points
//! become `external` or `agent_claimed` (the rest stays `unknown`), and a
//! hook's claim matches whether it comes before or after the change.
#![allow(clippy::single_range_in_vec_init)]

mod common;

use common::{vault, Agent};
use opensidian_mcp_core::exec::VaultState;
use opensidian_mcp_core::hunks::content_hash;
use opensidian_mcp_core::paths::VaultPath;
use opensidian_mcp_core::policy::Mode;
use opensidian_mcp_core::provenance::{Claim, ClaimStatus, CLAIM_WINDOW_MS};
use serde_json::{json, Value};

const OLD: &str = "# Hooked\n\nfirst line\n";
const NEW: &str = "# Hooked\n\nfirst line\nadded by the agent\n";
const P: &str = "Hooked.md";

fn len(s: &str) -> usize {
    s.chars().count()
}

fn claim(text: &str) -> Claim {
    Claim {
        id: String::new(),
        path: P.into(),
        content_hash: content_hash(text),
        ranges: None,
        client: "claude-code (self-reported)".into(),
        session: "cli".into(),
        note: None,
        at_ms: 0,
    }
}

/// An agent session on a vault that already holds `Hooked.md` = OLD, which
/// no tool has touched; the file is then changed on disk to NEW.
fn edited_outside() -> (Agent, VaultPath, u64) {
    let mut a = Agent::new(Mode::Edit, vault().with(P, OLD));
    let p = VaultPath::parse(P).unwrap();
    a.host.files.insert(p.clone(), NEW.into());
    let now = a.host.clock_ms;
    (a, p, now)
}

fn segments(a: &mut Agent) -> Value {
    let r = a.ok("note_read", json!({"path": P, "provenance": true}));
    r["segments"].clone()
}

fn kinds(segs: &Value) -> Vec<(u64, u64, String)> {
    segs.as_array()
        .unwrap()
        .iter()
        .map(|s| (s["from"].as_u64().unwrap(), s["to"].as_u64().unwrap(), s["origin"].as_str().unwrap().to_string()))
        .collect()
}

fn unknown_then(origin: &str) -> Vec<(u64, u64, String)> {
    vec![(0, len(OLD) as u64, "unknown".into()), (len(OLD) as u64, len(NEW) as u64, origin.into())]
}

#[test]
fn watch_claim_before_external_edit_of_untracked_note_labels_only_the_change() {
    let (mut a, p, now) = edited_outside();
    {
        let mut st = a.tools.state();
        // the hook runs right after the agent's write, before the watcher's tick
        let (_, status) = st.submit_claim(&p, Some(NEW), claim(NEW), now);
        assert_eq!(status, ClaimStatus::Pending, "no tool has seen the note yet");
        st.observe_external(&p, Some(OLD), NEW, now + 1_000);
        assert!(st.claims.pending().is_empty(), "the watcher's change took the claim");
    }
    let segs = segments(&mut a);
    assert_eq!(kinds(&segs), unknown_then("agent_claimed"), "{segs}");
    assert_eq!(segs[1]["client"], "claude-code (self-reported)");
}

#[test]
fn watch_claim_after_external_edit_of_untracked_note_labels_only_the_change() {
    let (mut a, p, now) = edited_outside();
    {
        let mut st = a.tools.state();
        st.observe_external(&p, Some(OLD), NEW, now);
        let (_, status) = st.submit_claim(&p, Some(NEW), claim(NEW), now + 30_000);
        assert_eq!(status, ClaimStatus::Matched);
    }
    assert_eq!(kinds(&segments(&mut a)), unknown_then("agent_claimed"));
}

#[test]
fn watch_external_edit_without_claim_is_external_only_on_changed_chars() {
    let mut a = Agent::new(Mode::Edit, vault().with(P, "# Hooked\n\nthe quick fox\n"));
    let p = VaultPath::parse(P).unwrap();
    let after = "# Hooked\n\nthe slow fox\n";
    a.host.files.insert(p.clone(), after.into());
    let now = a.host.clock_ms;
    a.tools.state().observe_external(&p, Some("# Hooked\n\nthe quick fox\n"), after, now);
    let k = kinds(&segments(&mut a));
    // one changed word, not the whole line, and nothing outside it
    let ext: usize = k.iter().filter(|s| s.2 == "external").map(|s| (s.1 - s.0) as usize).sum();
    let unk: usize = k.iter().filter(|s| s.2 == "unknown").map(|s| (s.1 - s.0) as usize).sum();
    assert!(k.iter().all(|s| s.2 == "external" || s.2 == "unknown"), "{k:?}");
    assert!((1..=4).contains(&ext), "only the new letters are external: {k:?}");
    assert_eq!(ext + unk, len(after));
    assert_eq!(k[0], (0, 14, "unknown".into()), "{k:?}");
}

#[test]
fn watch_external_edit_of_a_new_file_is_all_external_or_claimed() {
    let mut a = Agent::new(Mode::Edit, vault());
    let p = VaultPath::parse(P).unwrap();
    a.host.files.insert(p.clone(), NEW.into());
    let now = a.host.clock_ms;
    a.tools.state().observe_external(&p, None, NEW, now);
    assert_eq!(kinds(&segments(&mut a)), vec![(0, len(NEW) as u64, "external".to_string())]);
}

#[test]
fn watch_mcp_note_edit_seen_by_the_watcher_stays_agent() {
    let mut a = Agent::new(Mode::Edit, vault().with(P, OLD));
    let p = VaultPath::parse(P).unwrap();
    let h = a.hash(P);
    a.ok("note_edit", json!({"path": P, "base_hash": h,
        "hunks": [{"new_text": "added by the agent\n", "mode": "append"}]}));
    let written = a.text(P);
    assert_eq!(written, NEW);
    let now = a.host.clock_ms;
    // the watcher reports the app's own write (before = the index's old text)
    a.tools.state().observe_external(&p, Some(OLD), &written, now);
    let segs = segments(&mut a);
    assert_eq!(kinds(&segs), unknown_then("agent"), "{segs}");
    assert_eq!(segs[1]["how"], "direct");
}

#[test]
fn watch_report_older_than_an_mcp_write_changes_nothing() {
    // outside edit OLD -> MID; a tool reads MID (and syncs it) and writes NEW
    // before the watcher, which read MID, reaches the vault state
    let mid = "# Hooked\n\nfirst line!\n";
    let mut a = Agent::new(Mode::Edit, vault().with(P, mid));
    let p = VaultPath::parse(P).unwrap();
    let now = a.host.clock_ms;
    let h = a.hash(P);
    a.ok("note_edit", json!({"path": P, "base_hash": h,
        "hunks": [{"new_text": "more\n", "mode": "append"}]}));
    let before = kinds(&segments(&mut a));
    a.tools.state().observe_external(&p, Some(OLD), mid, now);
    assert_eq!(kinds(&segments(&mut a)), before, "the agent's write is not undone or relabelled");
    assert!(before.iter().any(|s| s.2 == "agent"));
}

#[test]
fn watch_external_edit_after_an_mcp_write_keeps_the_agent_text() {
    let mut a = Agent::new(Mode::Edit, vault().with(P, OLD));
    let p = VaultPath::parse(P).unwrap();
    let h = a.hash(P);
    a.ok("note_edit", json!({"path": P, "base_hash": h,
        "hunks": [{"new_text": "added by the agent\n", "mode": "append"}]}));
    let after = format!("{NEW}outside\n");
    a.host.files.insert(p.clone(), after.clone());
    let now = a.host.clock_ms;
    a.tools.state().observe_external(&p, Some(NEW), &after, now);
    let k = kinds(&segments(&mut a));
    let n = len(NEW) as u64;
    assert_eq!(k, vec![
        (0, len(OLD) as u64, "unknown".into()),
        (len(OLD) as u64, n, "agent".into()),
        (n, len(&after) as u64, "external".into()),
    ]);
}

#[test]
fn watch_claim_for_a_change_seen_before_tracking_matches_with_the_previous_text() {
    let (mut a, p, now) = edited_outside();
    {
        let mut st = a.tools.state();
        let (_, status) = st.submit_claim_recovering(&p, Some(NEW), Some(OLD), claim(NEW), now);
        assert_eq!(status, ClaimStatus::Matched);
    }
    assert_eq!(kinds(&segments(&mut a)), unknown_then("agent_claimed"));
    // without the previous text it waits, and expires as designed
    let (mut b, p, now) = edited_outside();
    {
        let mut st = b.tools.state();
        let (_, status) = st.submit_claim_recovering(&p, Some(NEW), None, claim(NEW), now);
        assert_eq!(status, ClaimStatus::Pending);
        assert_eq!(st.claims.expire(now + CLAIM_WINDOW_MS + 1).len(), 1);
    }
    assert_eq!(kinds(&segments(&mut b)), vec![(0, len(NEW) as u64, "unknown".to_string())]);
}

#[test]
fn watch_claim_older_than_the_window_does_not_match() {
    let (mut a, p, now) = edited_outside();
    {
        let mut st = a.tools.state();
        st.submit_claim(&p, Some(NEW), claim(NEW), now);
        st.observe_external(&p, Some(OLD), NEW, now + CLAIM_WINDOW_MS + 1);
    }
    assert_eq!(kinds(&segments(&mut a)), unknown_then("external"));
}

#[test]
fn watch_saved_overlay_is_the_baseline_and_rename_follows() {
    let mut a = Agent::new(Mode::Edit, vault().with(P, OLD));
    a.ok("note_read", json!({"path": P, "provenance": true}));
    let h = a.hash(P);
    a.ok("note_edit", json!({"path": P, "base_hash": h,
        "hunks": [{"new_text": "added by the agent\n", "mode": "append"}]}));
    // restart: the overlay of NEW is restored, not yet checked
    let saved: Value = serde_json::from_str(&a.tools.state().to_json().to_string()).unwrap();
    let mut st = VaultState::from_json(&saved).unwrap();
    let p = VaultPath::parse(P).unwrap();
    let after = format!("{NEW}x\n");
    st.observe_external(&p, Some(NEW), &after, a.host.clock_ms);
    let q = VaultPath::parse("Moved/Hooked.md").unwrap();
    st.renamed(&p, &q);
    assert!(st.provenance(&p).is_none());
    let prov = st.provenance(&q).expect("followed the rename");
    let s = prov.summary();
    assert_eq!((s.unknown, s.agent, s.external), (len(OLD), len(NEW) - len(OLD), 2));
}
