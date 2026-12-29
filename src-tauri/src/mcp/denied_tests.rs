// SPDX-License-Identifier: GPL-3.0-or-later
/* Agent access, refused calls: the native question an agent's refused call may raise, and
   what keeps it from being raised too often (one open per vault, identical refusals asked
   once, a cooldown after Deny, a per-minute cap, a quiet session, "Always deny"), and the
   exact config change "Allow always" and "Always deny" write. The answer comes from the
   `ask` closure, standing in for the native dialog. */
use super::cfg::*;
use super::denied::*;
use opensidian_mcp_core::paths::VaultPath;
use opensidian_mcp_core::policy::{Grant, Mode, Refusal};
use opensidian_mcp_core::protocol::{Decision, DeniedCall};
use serde_json::{json, Value};
use std::cell::Cell;
use std::sync::Mutex;

const V: &str = "0123456789abcdef0123456789abcdef";
const PATH: &str = "/my/vault A";

fn cfg() -> Value {
    json!({KEY: {"enabled": true, "vaults": {V: {
        "folder": "11:22", "served": true, "mode": "suggest",
        "toolsOff": ["ui_show"], "commands": ["graph:open"],
        "include": [], "exclude": ["Private", "Archive"]
    }}}})
}

fn stored() -> Access {
    Access::from_cfg(&cfg())
}

fn vp(s: &str) -> VaultPath {
    VaultPath::parse(s).unwrap()
}

fn mode_call(session: &str) -> DeniedCall {
    DeniedCall {
        session: session.into(),
        client: "claude-code".into(),
        tool: "note_edit".into(),
        target: Some("a.md".into()),
        refusal: Refusal::NeedsMode { tool: "note_edit".into(), needs: Mode::Edit, current: Mode::Suggest },
        grants: vec![Grant::Mode(Mode::Edit)],
        key: "note_edit".into(),
    }
}

fn path_call(session: &str, path: &str) -> DeniedCall {
    DeniedCall {
        session: session.into(),
        client: "claude-code".into(),
        tool: "note_read".into(),
        target: Some(path.into()),
        refusal: Refusal::PathExcluded(path.into()),
        grants: vec![Grant::Unexclude(vp("Private"))],
        key: "note_read:Private".into(),
    }
}

fn cmd_call(session: &str, id: &str) -> DeniedCall {
    DeniedCall {
        session: session.into(),
        client: "claude-code".into(),
        tool: "command_run".into(),
        target: Some(id.into()),
        refusal: Refusal::CommandNotAllowed(id.into()),
        grants: vec![Grant::Command(id.into())],
        key: format!("command_run:{id}"),
    }
}

/// one refused call through the gate at `now`, answered with `reply` if asked
fn run(gate: &Mutex<Gate>, a: &Access, c: &DeniedCall, now: u64, reply: Reply) -> (Outcome, bool) {
    let asked = Cell::new(false);
    let out = decide(gate, a, V, PATH, c, now, |_q| {
        asked.set(true);
        reply
    });
    (out, asked.get())
}

// ---- the answers ----------------------------------------------------------------

#[test]
fn deny_and_timeout_refuse_and_write_nothing() {
    for reply in [Reply::Answer(Answer::Deny), Reply::Timeout, Reply::NotShown] {
        let g = Mutex::new(Gate::new());
        let (out, asked) = run(&g, &stored(), &mode_call("s1"), 0, reply);
        assert!(asked);
        assert_eq!(out.decision, Decision::Deny, "{reply:?}");
        assert!(out.persist.is_empty(), "{reply:?}");
    }
}

#[test]
fn allow_once_stores_nothing() {
    let g = Mutex::new(Gate::new());
    let (out, _) = run(&g, &stored(), &mode_call("s1"), 0, Reply::Answer(Answer::AllowOnce));
    assert_eq!(out.decision, Decision::AllowOnce);
    assert!(out.persist.is_empty());
}

#[test]
fn allow_always_stores_the_minimal_change_per_kind() {
    let v = || V.to_string();
    let cases: Vec<(DeniedCall, Vec<Change>)> = vec![
        (mode_call("s"), vec![Change::Mode { vault: v(), mode: "edit".into() }]),
        (
            DeniedCall {
                tool: "ui_show".into(),
                target: None,
                refusal: Refusal::ToolDisabled("ui_show".into()),
                grants: vec![Grant::ToolOn("ui_show".into())],
                key: "ui_show".into(),
                ..mode_call("s")
            },
            vec![Change::Tool { vault: v(), tool: "ui_show".into(), on: true }],
        ),
        (
            cmd_call("s", "graph:open-local"),
            vec![Change::Commands { vault: v(), ids: vec!["graph:open".into(), "graph:open-local".into()] }],
        ),
        (
            path_call("s", "Private/a.md"),
            vec![Change::Folders { vault: v(), include: vec![], exclude: vec!["Archive".into()] }],
        ),
        (
            DeniedCall { grants: vec![Grant::Include(vp("Inbox/c.md"))], ..path_call("s", "Inbox/c.md") },
            vec![Change::Folders { vault: v(), include: vec!["Inbox/c.md".into()], exclude: vec!["Private".into(), "Archive".into()] }],
        ),
    ];
    for (c, want) in cases {
        let g = Mutex::new(Gate::new());
        let (out, asked) = run(&g, &stored(), &c, 0, Reply::Answer(Answer::AllowAlways));
        assert!(asked, "{c:?}");
        assert_eq!(out.decision, Decision::AllowAlways, "{c:?}");
        assert_eq!(out.persist, want, "{c:?}");
    }
}

#[test]
fn unreviewed_command_is_never_offered() {
    let g = Mutex::new(Gate::new());
    let (out, asked) = run(&g, &stored(), &cmd_call("s1", "app:delete-file"), 0, Reply::Answer(Answer::AllowAlways));
    assert!(!asked);
    assert_eq!(out.decision, Decision::Deny);
    assert!(out.persist.is_empty());
    assert_eq!(g.lock().unwrap().counts("s1").suppressed, 1);
}

#[test]
fn the_question_names_everything_and_quotes_the_agent() {
    let c = DeniedCall { client: format!("evil\n<b>{}</b>", "x".repeat(500)), ..mode_call("s1") };
    let g = Mutex::new(Gate::new());
    let body = Cell::new(String::new());
    decide(&g, &stored(), V, PATH, &c, 0, |q| {
        body.set(q.body().to_string());
        Reply::Answer(Answer::Deny)
    });
    let b = body.take();
    assert!(b.contains("\"/my/vault A\""), "{b}");
    assert!(b.contains("(self-reported)"), "{b}");
    assert!(b.contains("\"evil\\n<b>"), "the name is Debug-quoted: {b}");
    assert!(!b.contains(&"x".repeat(CLIENT_MAX + 1)), "the name is capped: {b}");
    assert!(b.contains("note_edit"), "{b}");
    assert!(b.contains("\"a.md\""), "{b}");
    assert!(b.contains("needs Edit mode"), "the blocking permission: {b}");
    assert!(b.contains("Mode: Suggest -> Edit"), "Allow always shows before -> after: {b}");
}

// ---- how often it may ask -----------------------------------------------------------

#[test]
fn one_open_question_per_vault() {
    let g = Mutex::new(Gate::new());
    let a = stored();
    let inner = Cell::new(None);
    decide(&g, &a, V, PATH, &mode_call("s1"), 0, |_q| {
        // another refusal while the dialog is open: refused at once, not queued
        let (out, asked) = run(&g, &a, &cmd_call("s2", "graph:open-local"), 1, Reply::Answer(Answer::AllowAlways));
        inner.set(Some((out.decision, asked)));
        Reply::Answer(Answer::Deny)
    });
    assert_eq!(inner.get(), Some((Decision::Deny, false)));
    assert_eq!(g.lock().unwrap().counts("s2").suppressed, 1);
}

#[test]
fn identical_refusal_is_asked_once_per_session() {
    let g = Mutex::new(Gate::new());
    let a = stored();
    let (_, asked) = run(&g, &a, &mode_call("s1"), 0, Reply::Answer(Answer::AllowOnce));
    assert!(asked);
    // the same tool + target again: refused, not asked (Allow once was that one call)
    let (out, asked) = run(&g, &a, &mode_call("s1"), 120_000, Reply::Answer(Answer::AllowOnce));
    assert!(!asked);
    assert_eq!(out.decision, Decision::Deny);
    // another session asks
    let (_, asked) = run(&g, &a, &mode_call("s2"), 120_000, Reply::Answer(Answer::Deny));
    assert!(asked);
}

#[test]
fn burst_of_twenty_asks_once() {
    let g = Mutex::new(Gate::new());
    let a = stored();
    let mut asked_n = 0;
    for i in 0..20u64 {
        let c = path_call("s1", &format!("Private/n{i}.md"));
        let (out, asked) = run(&g, &a, &c, i * 10, Reply::Answer(Answer::Deny));
        asked_n += asked as usize;
        assert_eq!(out.decision, Decision::Deny);
    }
    assert_eq!(asked_n, 1);
    let n = g.lock().unwrap().counts("s1");
    assert_eq!((n.refused, n.asked, n.suppressed), (20, 1, 19));
}

#[test]
fn cooldown_after_deny_per_session() {
    let g = Mutex::new(Gate::new());
    let a = stored();
    run(&g, &a, &mode_call("s1"), 0, Reply::Answer(Answer::Deny));
    let (_, asked) = run(&g, &a, &cmd_call("s1", "graph:open-local"), COOLDOWN_MS - 1, Reply::Answer(Answer::Deny));
    assert!(!asked, "inside the cooldown");
    let (_, asked) = run(&g, &a, &cmd_call("s2", "graph:open-local"), COOLDOWN_MS - 1, Reply::Answer(Answer::Deny));
    assert!(asked, "the cooldown is per session");
    let (_, asked) = run(&g, &a, &cmd_call("s1", "graph:open-local"), 3 * COOLDOWN_MS, Reply::Answer(Answer::Deny));
    assert!(asked, "after the cooldown");
}

#[test]
fn cooldown_runs_from_the_answer_not_from_the_call() {
    let g = Mutex::new(Gate::new());
    let a = stored();
    // the user takes a while to press Deny
    let out = decide(&g, &a, V, PATH, &mode_call("s1"), 0, |_q| {
        std::thread::sleep(std::time::Duration::from_millis(40));
        Reply::Answer(Answer::Deny)
    });
    assert_eq!(out.decision, Decision::Deny);
    // a full cooldown after the CALL, but not yet after the answer
    let (_, asked) = run(&g, &a, &cmd_call("s1", "graph:open-local"), COOLDOWN_MS + 5, Reply::Answer(Answer::Deny));
    assert!(!asked, "a slow Deny must still get the whole cooldown");
}

#[test]
fn timeout_also_starts_the_cooldown() {
    let g = Mutex::new(Gate::new());
    let a = stored();
    run(&g, &a, &mode_call("s1"), 0, Reply::Timeout);
    let (_, asked) = run(&g, &a, &cmd_call("s1", "graph:open-local"), 1000, Reply::Answer(Answer::Deny));
    assert!(!asked);
}

#[test]
fn per_minute_cap_across_sessions() {
    let g = Mutex::new(Gate::new());
    let a = stored();
    let mut asked_n = 0;
    for i in 0..(PER_MINUTE + 3) {
        let (_, asked) = run(&g, &a, &mode_call(&format!("s{i}")), i as u64, Reply::Answer(Answer::AllowOnce));
        asked_n += asked as usize;
    }
    assert_eq!(asked_n, PER_MINUTE);
    let (_, asked) = run(&g, &a, &mode_call("late"), 60_001, Reply::Answer(Answer::AllowOnce));
    assert!(asked, "the window moved on");
}

#[test]
fn deny_and_dont_ask_again_quiets_the_session() {
    let g = Mutex::new(Gate::new());
    let a = stored();
    let (out, _) = run(&g, &a, &mode_call("s1"), 0, Reply::Answer(Answer::DenySession));
    assert_eq!(out.decision, Decision::Deny);
    assert!(out.persist.is_empty(), "the session answer is never stored");
    for t in [COOLDOWN_MS * 5, COOLDOWN_MS * 50] {
        let (_, asked) = run(&g, &a, &cmd_call("s1", "graph:open-local"), t, Reply::Answer(Answer::AllowOnce));
        assert!(!asked);
    }
    let (_, asked) = run(&g, &a, &cmd_call("s2", "graph:open-local"), COOLDOWN_MS * 50, Reply::Answer(Answer::Deny));
    assert!(asked);
    g.lock().unwrap().end_session("s1");
    let (_, asked) = run(&g, &a, &cmd_call("s1", "graph:open-local"), COOLDOWN_MS * 60, Reply::Answer(Answer::Deny));
    assert!(asked, "a new connection is a new session");
}

// ---- Always deny ------------------------------------------------------------------

#[test]
fn always_deny_persists_exactly_the_key() {
    let g = Mutex::new(Gate::new());
    let (out, _) = run(&g, &stored(), &path_call("s1", "Private/a.md"), 0, Reply::Answer(Answer::AlwaysDeny));
    assert_eq!(out.decision, Decision::Deny);
    assert_eq!(out.persist, vec![Change::AskDeny { vault: V.into(), keys: vec!["note_read:Private".into()] }]);
    // written through the one writer, it is what the vault entry holds, nothing else changed
    let mut v = cfg();
    let before = stored();
    for c in &out.persist {
        apply(&mut v, c);
    }
    let after = Access::from_cfg(&v);
    assert_eq!(after.vault(V).ask_deny, vec!["note_read:Private".to_string()]);
    let mut same = after.clone();
    same.vaults.get_mut(V).unwrap().ask_deny.clear();
    // #563: every write runs the per-vault migration first, so the marker is set; the
    // entries themselves (served included: global ON + served = on) are unchanged
    assert!(!before.per_vault && after.per_vault);
    assert_eq!(same.vaults, before.vaults);
}

#[test]
fn always_denied_refusal_opens_no_dialog_and_another_key_still_asks() {
    let mut v = cfg();
    apply(&mut v, &Change::AskDeny { vault: V.into(), keys: vec!["note_read:Private".into()] });
    let a = Access::from_cfg(&v);
    let g = Mutex::new(Gate::new());
    // identical key, other file in the same folder, other session, much later: silent
    let (out, asked) = run(&g, &a, &path_call("s9", "Private/z.md"), 10 * COOLDOWN_MS, Reply::Answer(Answer::AllowOnce));
    assert!(!asked);
    assert_eq!(out.decision, Decision::Deny);
    let n = g.lock().unwrap().counts("s9");
    assert_eq!((n.refused, n.suppressed), (1, 1));
    // a different key asks
    let (_, asked) = run(&g, &a, &mode_call("s9"), 10 * COOLDOWN_MS, Reply::Answer(Answer::Deny));
    assert!(asked);
}

#[test]
fn ask_deny_list_is_validated_and_asked_from_the_page() {
    let v = || V.to_string();
    let ok = validate(Change::AskDeny { vault: v(), keys: vec!["note_read:Private".into(), "note_read:Private".into(), "command_run:graph:open".into()] }).unwrap();
    assert_eq!(ok, Change::AskDeny { vault: v(), keys: vec!["note_read:Private".into(), "command_run:graph:open".into()] });
    assert!(validate(Change::AskDeny { vault: v(), keys: vec!["no_such_tool".into()] }).is_err());
    let many: Vec<String> = (0..=LIST_MAX).map(|i| format!("note_read:F{i}")).collect();
    assert!(validate(Change::AskDeny { vault: v(), keys: many }).is_err());
    // removing an entry from Settings is a page change: the native dialog, before -> after
    assert_eq!(page_rule(&Change::AskDeny { vault: v(), keys: vec![] }), PageRule::Ask);
    let mut c = cfg();
    apply(&mut c, &Change::AskDeny { vault: v(), keys: vec!["note_read:Private".into()] });
    let a = Access::from_cfg(&c);
    let (_, q) = page_question(&a, vec![Change::AskDeny { vault: v(), keys: vec![] }], PATH, V).unwrap().unwrap();
    assert!(q.body().contains("Never ask about"), "{}", q.body());
    assert!(q.body().contains("\"note_read:Private\" -> (none)"), "{}", q.body());
    // a junk entry in the stored config is dropped, never honoured
    let junk = json!({KEY: {"enabled": true, "vaults": {V: {"served": true, "askDeny": ["x", 3, "note_read:Private"]}}}});
    assert_eq!(Access::from_cfg(&junk).vault(V).ask_deny, vec!["note_read:Private".to_string()]);
}
