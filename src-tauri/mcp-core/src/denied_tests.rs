// SPDX-License-Identifier: GPL-3.0-or-later
//! A refused call can be put to the user: which refusals ask at all, the
//! smallest change that would have permitted the call ("Allow always"), the
//! one-call widening ("Allow once"), the key an "Always deny" stores, and the
//! Server asking through its hook at most once per call.

use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use crate::host::{Host, MemHost};
use crate::paths::VaultPath;
use crate::policy::{Grant, Mode, Policy, RateClass, Refusal};
use crate::protocol::{CallCtx, Decision, DeniedCall, Server, ToolError, ToolExecutor, ToolOutput};

fn vp(s: &str) -> VaultPath {
    VaultPath::parse(s).unwrap()
}

/// every Refusal variant, one value each: adding a variant without a row
/// here (and a rule in Refusal::asks) does not build
fn every_refusal() -> Vec<Refusal> {
    let all = vec![
        Refusal::UnknownTool("x".into()),
        Refusal::NeedsMode { tool: "note_edit".into(), needs: Mode::Edit, current: Mode::Suggest },
        Refusal::ToolDisabled("note_read".into()),
        Refusal::NoCommandsAllowed,
        Refusal::CommandNotAllowed("graph:open".into()),
        Refusal::PathExcluded("Private/a.md".into()),
        Refusal::RateLimited { class: RateClass::Read, retry_after_ms: 10 },
    ];
    for r in &all {
        // exhaustive: the compiler names a new variant here
        match r {
            Refusal::UnknownTool(_)
            | Refusal::NeedsMode { .. }
            | Refusal::ToolDisabled(_)
            | Refusal::NoCommandsAllowed
            | Refusal::CommandNotAllowed(_)
            | Refusal::PathExcluded(_)
            | Refusal::RateLimited { .. } => {}
        }
    }
    all
}

#[test]
fn refusal_kinds_that_ask_table() {
    for r in every_refusal() {
        let want = match &r {
            Refusal::UnknownTool(_) => false,
            Refusal::RateLimited { .. } => false,
            Refusal::NeedsMode { .. } => true,
            Refusal::ToolDisabled(_) => true,
            Refusal::NoCommandsAllowed => true,
            Refusal::CommandNotAllowed(_) => true,
            Refusal::PathExcluded(_) => true,
        };
        assert_eq!(r.asks(), want, "{r:?}");
    }
}

// ---- Allow always: the minimal change, one per kind -------------------------

#[test]
fn grant_for_needs_mode_is_that_mode_only() {
    let p = Policy::with_mode(Mode::Suggest);
    let r = p.check_tool("note_edit").unwrap_err();
    assert_eq!(p.grants(&r, "note_edit", None), vec![Grant::Mode(Mode::Edit)]);
    // Read -> Suggest tool: raise to Suggest, not to Edit
    let p = Policy::with_mode(Mode::Read);
    let r = p.check_tool("note_propose_edit").unwrap_err();
    assert_eq!(p.grants(&r, "note_propose_edit", None), vec![Grant::Mode(Mode::Suggest)]);
}

#[test]
fn grant_for_disabled_tool_switches_on_that_tool_only() {
    let mut p = Policy::default();
    p.disabled_tools.insert("note_read".into());
    p.disabled_tools.insert("vault_search".into());
    let r = p.check_tool("note_read").unwrap_err();
    assert_eq!(p.grants(&r, "note_read", None), vec![Grant::ToolOn("note_read".into())]);
    let after = p.with_grants(&p.grants(&r, "note_read", None));
    assert!(after.disabled_tools.contains("vault_search"));
    assert!(!after.disabled_tools.contains("note_read"));
}

#[test]
fn grant_covers_every_tool_level_block_of_one_call() {
    // one dialog per call: mode too low AND the tool switched off = both, in one answer
    let mut p = Policy::with_mode(Mode::Read);
    p.disabled_tools.insert("note_edit".into());
    let r = p.check_tool("note_edit").unwrap_err();
    let g = p.grants(&r, "note_edit", None);
    assert_eq!(g, vec![Grant::Mode(Mode::Edit), Grant::ToolOn("note_edit".into())]);
    assert!(p.with_grants(&g).check_tool("note_edit").is_ok());
}

#[test]
fn grant_for_commands_adds_exactly_that_id() {
    let p = Policy::with_mode(Mode::Read);
    let r = p.check_command("graph:open").unwrap_err();
    assert_eq!(r, Refusal::NoCommandsAllowed);
    assert_eq!(p.grants(&r, "command_run", Some("graph:open")), vec![Grant::Command("graph:open".into())]);
    // without an id nothing could be allowed: no grant, so no dialog
    assert!(p.grants(&r, "command_run", None).is_empty());

    let mut p = Policy::with_mode(Mode::Read);
    p.command_allowlist.insert("app:go-back".into());
    let r = p.check_command("graph:open").unwrap_err();
    let g = p.grants(&r, "command_run", Some("graph:open"));
    assert_eq!(g, vec![Grant::Command("graph:open".into())]);
    let after = p.with_grants(&g);
    assert_eq!(after.command_allowlist.len(), 2);
    assert_eq!(after.mode, Mode::Read);
}

#[test]
fn grant_for_excluded_path_removes_only_the_blocking_exclude() {
    let mut p = Policy::default();
    p.exclude = vec![vp("Private"), vp("Archive")];
    let r = p.check_path(&vp("Private/a.md")).unwrap_err();
    let g = p.grants(&r, "note_read", None);
    assert_eq!(g, vec![Grant::Unexclude(vp("Private"))]);
    let after = p.with_grants(&g);
    assert_eq!(after.exclude, vec![vp("Archive")]);
    assert!(after.path_visible(&vp("Private/a.md")));
    assert_eq!(after.mode, p.mode);
}

#[test]
fn grant_for_path_outside_includes_adds_exactly_that_path() {
    let mut p = Policy::default();
    p.include = vec![vp("Projects")];
    let r = p.check_path(&vp("Inbox/c.md")).unwrap_err();
    let g = p.grants(&r, "note_read", None);
    assert_eq!(g, vec![Grant::Include(vp("Inbox/c.md"))]);
    let after = p.with_grants(&g);
    assert!(after.path_visible(&vp("Inbox/c.md")));
    assert!(!after.path_visible(&vp("Inbox/d.md")));
}

#[test]
fn grants_never_for_unknown_tool_or_rate_limit() {
    let p = Policy::default();
    assert!(p.grants(&Refusal::UnknownTool("x".into()), "x", None).is_empty());
    let rl = Refusal::RateLimited { class: RateClass::Read, retry_after_ms: 5 };
    assert!(p.grants(&rl, "note_read", None).is_empty());
}

// ---- Allow once: that one call, nothing kept ---------------------------------

#[test]
fn once_policy_shows_exactly_the_one_path_and_keeps_the_exclude() {
    let mut p = Policy::default();
    p.exclude = vec![vp("Private")];
    let r = p.check_path(&vp("Private/a.md")).unwrap_err();
    let once = p.once_with(&p.grants(&r, "note_read", None), Some(&vp("Private/a.md")));
    assert!(once.path_visible(&vp("Private/a.md")));
    assert!(!once.path_visible(&vp("Private/b.md")));
    assert_eq!(once.exclude, p.exclude);
}

// ---- the key "Always deny" stores ---------------------------------------------

#[test]
fn deny_keys_per_kind() {
    let mut p = Policy::with_mode(Mode::Suggest);
    p.exclude = vec![vp("Private")];
    p.include = vec![vp("Projects"), vp("Private")];
    let r = p.check_tool("note_edit").unwrap_err();
    assert_eq!(p.deny_key(&r, "note_edit", None).as_deref(), Some("note_edit"));
    let r = Refusal::ToolDisabled("note_read".into());
    assert_eq!(p.deny_key(&r, "note_read", None).as_deref(), Some("note_read"));
    let r = Refusal::CommandNotAllowed("graph:open".into());
    assert_eq!(p.deny_key(&r, "command_run", Some("graph:open")).as_deref(), Some("command_run:graph:open"));
    let r = Refusal::NoCommandsAllowed;
    assert_eq!(p.deny_key(&r, "command_run", Some("graph:open")).as_deref(), Some("command_run:graph:open"));
    // the excluded folder that blocked it, not the file
    let r = p.check_path(&vp("Private/sub/a.md")).unwrap_err();
    assert_eq!(p.deny_key(&r, "note_read", None).as_deref(), Some("note_read:Private"));
    // blocked by the include list: the path itself
    let r = p.check_path(&vp("Inbox/c.md")).unwrap_err();
    assert_eq!(p.deny_key(&r, "note_read", None).as_deref(), Some("note_read:Inbox/c.md"));
    assert_eq!(p.deny_key(&Refusal::UnknownTool("x".into()), "x", None), None);
}

// ---- the Server asks through its hook ------------------------------------------

/// checks the policy the way the real bodies do (path / command), records what ran
#[derive(Default)]
struct Rec {
    ran: Vec<String>,
}

impl ToolExecutor for Rec {
    fn call(
        &mut self,
        _host: &mut dyn Host,
        cx: &mut CallCtx<'_>,
        name: &str,
        args: &Map<String, Value>,
    ) -> Result<ToolOutput, ToolError> {
        if name == "command_run" {
            let id = args.get("id").and_then(Value::as_str).unwrap_or("");
            cx.policy.check_command(id)?;
        }
        if let Some(p) = args.get("path").and_then(Value::as_str) {
            cx.policy.check_path(&vp(p))?;
        }
        self.ran.push(name.to_string());
        Ok(json!({ "ok": name }).into())
    }
}

type Seen = Arc<Mutex<Vec<DeniedCall>>>;

fn server_with(policy: Policy, answer: Decision) -> (Server<Rec>, Seen) {
    let seen: Seen = Arc::default();
    let s2 = seen.clone();
    let mut s = Server::new("s1", policy, Rec::default());
    s.denied = Some(Arc::new(move |c: &DeniedCall| {
        s2.lock().unwrap().push(c.clone());
        answer
    }));
    (s, seen)
}

fn init<E: ToolExecutor>(s: &mut Server<E>, h: &mut MemHost) {
    s.handle_line(h, &json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"evil\n<b>agent</b>","version":"1"}}}).to_string());
    s.handle_line(h, &json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string());
}

fn call<E: ToolExecutor>(s: &mut Server<E>, h: &mut MemHost, id: i64, name: &str, args: Value) -> Value {
    let out = s.handle_line(h, &json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}}).to_string());
    assert_eq!(out.len(), 1, "{out:?}");
    serde_json::from_str::<Value>(&out[0]).unwrap()["result"].clone()
}

fn is_error(r: &Value) -> bool {
    r["isError"] == json!(true)
}

fn edit_args() -> Value {
    json!({"path": "a.md", "base_hash": "00", "hunks": [{"old_text": "x", "new_text": "y", "mode": "replace"}]})
}

#[test]
fn deny_is_the_normal_refusal_and_changes_nothing() {
    let p = Policy::with_mode(Mode::Suggest);
    let (mut s, seen) = server_with(p.clone(), Decision::Deny);
    let mut h = MemHost::new();
    init(&mut s, &mut h);
    let r = call(&mut s, &mut h, 1, "note_edit", edit_args());
    assert!(is_error(&r), "{r}");
    assert!(r.to_string().contains("Edit mode"), "{r}");
    assert!(s.executor.ran.is_empty());
    assert_eq!(s.policy, p);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].tool, "note_edit");
    assert_eq!(seen[0].session, "s1");
    // the client's own words as one line of plain text (the app quotes them)
    assert_eq!(seen[0].client, "evil <b>agent</b>");
    assert_eq!(seen[0].grants, vec![Grant::Mode(Mode::Edit)]);
    assert_eq!(seen[0].key, "note_edit");
}

#[test]
fn allow_once_runs_that_call_only_and_keeps_the_policy() {
    let p = Policy::with_mode(Mode::Suggest);
    let (mut s, seen) = server_with(p.clone(), Decision::AllowOnce);
    let mut h = MemHost::new();
    init(&mut s, &mut h);
    let r = call(&mut s, &mut h, 1, "note_edit", edit_args());
    assert!(!is_error(&r), "{r}");
    assert_eq!(s.executor.ran, vec!["note_edit"]);
    assert_eq!(s.policy, p, "Allow once stores nothing");
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn allow_once_path_does_not_open_the_folder() {
    let mut p = Policy::default();
    p.exclude = vec![vp("Private")];
    let (mut s, _seen) = server_with(p.clone(), Decision::AllowOnce);
    let mut h = MemHost::new();
    init(&mut s, &mut h);
    assert!(!is_error(&call(&mut s, &mut h, 1, "note_read", json!({"path": "Private/a.md"}))));
    assert_eq!(s.policy, p);
    assert!(!s.policy.path_visible(&vp("Private/b.md")));
}

#[test]
fn allow_always_applies_the_grant_to_the_session() {
    let (mut s, _seen) = server_with(Policy::with_mode(Mode::Suggest), Decision::AllowAlways);
    let mut h = MemHost::new();
    init(&mut s, &mut h);
    assert!(!is_error(&call(&mut s, &mut h, 1, "note_edit", edit_args())));
    assert_eq!(s.policy.mode, Mode::Edit);
}

#[test]
fn command_target_is_the_id() {
    let (mut s, seen) = server_with(Policy::with_mode(Mode::Read), Decision::Deny);
    let mut h = MemHost::new();
    init(&mut s, &mut h);
    assert!(is_error(&call(&mut s, &mut h, 1, "command_run", json!({"id": "graph:open"}))));
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].target.as_deref(), Some("graph:open"));
    assert_eq!(seen[0].key, "command_run:graph:open");
}

#[test]
fn path_target_is_the_refused_path() {
    let mut p = Policy::default();
    p.exclude = vec![vp("Private")];
    let (mut s, seen) = server_with(p, Decision::Deny);
    let mut h = MemHost::new();
    init(&mut s, &mut h);
    assert!(is_error(&call(&mut s, &mut h, 1, "note_read", json!({"path": "Private/a.md"}))));
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].target.as_deref(), Some("Private/a.md"));
    assert_eq!(seen[0].refusal, Refusal::PathExcluded("Private/a.md".into()));
}

#[test]
fn unknown_tool_and_rate_limit_never_ask() {
    let mut p = Policy::default();
    p.read_limit = crate::policy::RateLimit { max: 1, window_ms: 1_000_000 };
    let (mut s, seen) = server_with(p, Decision::AllowOnce);
    let mut h = MemHost::new();
    init(&mut s, &mut h);
    let out = s.handle_line(&mut h, &json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"proposal_accept","arguments":{}}}).to_string());
    assert!(out[0].contains("error"), "{out:?}");
    assert!(!is_error(&call(&mut s, &mut h, 2, "note_read", json!({"path": "a.md"}))));
    let r = call(&mut s, &mut h, 3, "note_read", json!({"path": "a.md"}));
    assert!(is_error(&r) && r.to_string().contains("too many"), "{r}");
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn at_most_one_question_per_call() {
    // Allow once raises the mode for this call; the path is still excluded: refused, not asked again
    let mut p = Policy::with_mode(Mode::Suggest);
    p.exclude = vec![vp("Private")];
    let (mut s, seen) = server_with(p, Decision::AllowOnce);
    let mut h = MemHost::new();
    init(&mut s, &mut h);
    let r = call(&mut s, &mut h, 1, "note_edit", json!({"path": "Private/a.md", "base_hash": "00", "hunks": [{"old_text": "x", "new_text": "y", "mode": "replace"}]}));
    assert!(is_error(&r), "{r}");
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(s.executor.ran.is_empty());
}

#[test]
fn without_a_hook_nothing_changes() {
    let mut s = Server::new("s1", Policy::with_mode(Mode::Suggest), Rec::default());
    let mut h = MemHost::new();
    init(&mut s, &mut h);
    assert!(is_error(&call(&mut s, &mut h, 1, "note_edit", edit_args())));
    assert!(s.executor.ran.is_empty());
}
