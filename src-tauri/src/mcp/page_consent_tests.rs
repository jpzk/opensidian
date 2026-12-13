// SPDX-License-Identifier: GPL-3.0-or-later
/* Agent access, page changes: the rule over every Change variant, one question per user
   action (a batch), the page's own limit (one open, a cooldown after Cancel, a per-minute
   cap) and the three coarse per-vault switches (Read all / Write all / Read & write). */
use super::cfg::*;
use opensidian_mcp_core::policy::Mode;
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

const V: &str = "0123456789abcdef0123456789abcdef";
const FA: &str = "11:22";
const PATH: &str = "/my/vault A";

/// one sample of every variant. `covered` matches without a wildcard: a new variant does not
/// build until it is listed here, and then the test below makes it state its page rule.
fn samples() -> Vec<Change> {
    let v = || V.to_string();
    vec![
        Change::Enabled(true),
        Change::Served { vault: v(), on: true },
        Change::Bind { vault: v(), folder: FA.into() },
        Change::Mode { vault: v(), mode: "read".into() },
        Change::Tool { vault: v(), tool: "note_read".into(), on: false },
        Change::Commands { vault: v(), ids: vec![] },
        Change::Folders { vault: v(), include: vec![], exclude: vec![] },
        Change::TcpOn { vault: v(), on: false },
        Change::TcpPort { vault: v(), port: None },
        Change::TcpBind { vault: v(), addr: "127.0.0.1".into(), network: false },
        Change::TcpToken { vault: v(), token: new_token() },
        Change::TcpAllow { vault: v(), hosts: vec![], origins: vec![] },
        Change::Access { vault: v(), read: true, write: false },
        Change::AskDeny { vault: v(), keys: vec![] },
    ]
}

fn covered(c: &Change) -> usize {
    match c {
        Change::Enabled(_) => 0,
        Change::Served { .. } => 1,
        Change::Bind { .. } => 2,
        Change::Mode { .. } => 3,
        Change::Tool { .. } => 4,
        Change::Commands { .. } => 5,
        Change::Folders { .. } => 6,
        Change::TcpOn { .. } => 7,
        Change::TcpPort { .. } => 8,
        Change::TcpBind { .. } => 9,
        Change::TcpToken { .. } => 10,
        Change::TcpAllow { .. } => 11,
        Change::Access { .. } => 12,
        Change::AskDeny { .. } => 13,
    }
}

#[test]
fn page_rule_is_stated_for_every_variant() {
    let s = samples();
    let mut seen: Vec<usize> = s.iter().map(covered).collect();
    seen.sort();
    assert_eq!(seen, (0..14).collect::<Vec<_>>(), "one sample per variant");
    for c in &s {
        let want = if matches!(c, Change::Bind { .. }) { PageRule::NotFromPage } else { PageRule::Ask };
        assert_eq!(page_rule(c), want, "{c:?}");
    }
}

fn full() -> Access {
    Access::from_cfg(&json!({KEY: {"enabled": true, "vaults": {V: {
        "folder": FA, "served": true, "mode": "suggest",
        "toolsOff": ["ui_show"], "commands": ["graph:open"],
        "include": ["Projects"], "exclude": ["Private"],
        "tcp": {"on": true, "port": 47300, "token": "ab".repeat(32), "hosts": ["a.ts.net"], "origins": []}
    }}}}))
}

/// the four changes of the harness case, as one Save of the Advanced section
fn plugin_like() -> Vec<Change> {
    let v = || V.to_string();
    vec![
        Change::Folders { vault: v(), include: vec!["Projects".into()], exclude: vec![] },
        Change::Tool { vault: v(), tool: "ui_show".into(), on: true },
        Change::Mode { vault: v(), mode: "read".into() },
        Change::TcpPort { vault: v(), port: Some(47301) },
    ]
}

#[test]
fn page_batch_is_one_question_listing_every_change() {
    let asked = Cell::new(0);
    let body = RefCell::new(String::new());
    let out = set_batch_with(&full(), plugin_like(), PATH, V, |_, q| {
        asked.set(asked.get() + 1);
        *body.borrow_mut() = q.body().to_string();
        false
    });
    assert_eq!(out, Ok(None), "Cancel writes nothing of the batch");
    assert_eq!(asked.get(), 1, "one question for the whole save");
    let body = body.into_inner();
    for w in [PATH, "\"Private\" -> (none)", "ui_show", "off -> on", "Suggest -> Read", "47300 -> 47301"] {
        assert!(body.contains(w), "shows {w:?}: {body:?}");
    }
    let out = set_batch_with(&full(), plugin_like(), PATH, V, |_, _| true);
    assert_eq!(out, Ok(Some(plugin_like())), "Allow writes all of it");
    // one invalid change refuses the whole batch before anything is asked
    let mut bad = plugin_like();
    bad.push(Change::Mode { vault: V.into(), mode: "root".into() });
    let asked = Cell::new(false);
    assert!(set_batch_with(&full(), bad, PATH, V, |_, _| {
        asked.set(true);
        true
    })
    .is_err());
    assert!(!asked.get());
    // a batch that changes nothing asks nothing and writes nothing
    let same = vec![Change::Mode { vault: V.into(), mode: "suggest".into() }];
    assert_eq!(set_batch_with(&full(), same, PATH, V, |_, _| panic!("asked for a no-op")), Ok(None));
    assert_eq!(set_batch_with(&full(), vec![], PATH, V, |_, _| panic!("asked for nothing")), Ok(None));
}

#[test]
fn page_batch_before_after_is_cumulative() {
    // two steps of the same field in one save: the question shows the first before and the last after
    let c = vec![Change::Mode { vault: V.into(), mode: "edit".into() }, Change::Mode { vault: V.into(), mode: "read".into() }];
    let body = RefCell::new(String::new());
    let _ = set_batch_with(&full(), c, PATH, V, |_, q| {
        *body.borrow_mut() = q.body().to_string();
        false
    });
    let body = body.into_inner();
    assert!(body.contains("Suggest -> Edit") && body.contains("Edit -> Read"), "{body:?}");
}

#[test]
fn page_requests_parse_single_and_batch() {
    let one = changes_from_page(&json!({"mode": "read"}), V).unwrap();
    assert_eq!(one, vec![Change::Mode { vault: V.into(), mode: "read".into() }]);
    let many = changes_from_page(
        &json!({"batch": [{"include": ["Projects"], "exclude": []}, {"tool": "ui_show", "on": true}, {"mode": "read"}, {"tcpPort": 47301, "vault": "x"}]}),
        V,
    )
    .unwrap();
    assert_eq!(many, plugin_like(), "the vault is always the window's");
    assert!(changes_from_page(&json!({"batch": [{"batch": [{"mode": "read"}]}]}), V).is_err(), "no nesting");
    let big: Vec<_> = (0..BATCH_MAX + 1).map(|_| json!({"mode": "read"})).collect();
    assert!(changes_from_page(&json!({"batch": big}), V).is_err(), "bounded");
    assert!(changes_from_page(&json!({"batch": "x"}), V).is_err());
    assert_eq!(
        changes_from_page(&json!({"access": {"read": true, "write": false}}), V).unwrap(),
        vec![Change::Access { vault: V.into(), read: true, write: false }]
    );
}

#[test]
fn page_gate_one_open_cooldown_and_per_minute_cap() {
    let t0 = Instant::now();
    let mut g = PageGate::new();
    g.begin(t0).unwrap();
    assert!(g.begin(t0).is_err(), "a second request while one is open is refused");
    g.end(t0, false);
    // after Cancel: refused during the cooldown, then fine again
    assert!(g.begin(t0 + PAGE_COOLDOWN - Duration::from_millis(1)).is_err(), "cooldown after Cancel");
    let t1 = t0 + PAGE_COOLDOWN;
    g.begin(t1).unwrap();
    g.end(t1, true);
    // Allow has no cooldown, but the per-minute cap counts every question
    let mut n = 2;
    while n < PAGE_PER_MINUTE {
        g.begin(t1).unwrap();
        g.end(t1, true);
        n += 1;
    }
    assert!(g.begin(t1).is_err(), "at most {PAGE_PER_MINUTE} questions a minute");
    g.begin(t0 + Duration::from_secs(61)).unwrap();
    // a request that asks nothing (a no-op) can give its place back without counting
    let mut g = PageGate::new();
    g.begin(t0).unwrap();
    g.release();
    g.begin(t0).unwrap();
}

#[test]
fn page_gate_is_not_the_shared_queue() {
    let cfg = include_str!("cfg.rs");
    let main = include_str!("../main.rs");
    let set = &main[main.find("async fn agent_set(").unwrap()..];
    let set = &set[..set.find("\n}\n").unwrap()];
    assert!(!set.contains("consent::ask_sync(") && !set.contains("consent::admit("), "agent_set has its own limit");
    assert!(set.contains("PageTicket::take()"), "agent_set takes the page gate");
    assert!(cfg.contains("pub static PAGE_GATE"));
}

fn rw(a: &Access) -> (bool, bool) {
    let r = report(a, V);
    (r["access"]["read"] == true, r["access"]["write"] == true)
}

/// `c` applied through the same path the app writes with
fn applied(a: &Access, c: &Change) -> Access {
    let mut v = json!({KEY: {"enabled": a.enabled, "vaults": {}}});
    for (id, va) in &a.vaults {
        let mut r = serde_json::to_value(va).unwrap();
        r["folder"] = json!(va.folder);
        r["tcp"]["token"] = json!(va.tcp.token.expose());
        v[KEY]["vaults"][id] = r;
    }
    crate::cfgstore::apply(&mut v, &[crate::cfgstore::Op::Agent(c.clone())]);
    Access::from_cfg(&v)
}

#[test]
fn page_access_switches_one_question_each() {
    let off = Access::from_cfg(&json!({KEY: {"vaults": {V: {"folder": FA, "served": false}}}}));
    assert_eq!(rw(&off), (false, false), "default off");
    let ask = |a: &Access, read: bool, write: bool| -> (usize, String, Option<Vec<Change>>) {
        let (n, body) = (Cell::new(0), RefCell::new(String::new()));
        let c = vec![Change::Access { vault: V.into(), read, write }];
        let out = set_batch_with(a, c.clone(), PATH, V, |_, q| {
            n.set(n.get() + 1);
            *body.borrow_mut() = q.body().to_string();
            false
        });
        assert_eq!(out, Ok(None), "Cancel writes nothing");
        (n.get(), body.into_inner(), set_batch_with(a, c, PATH, V, |_, _| true).unwrap())
    };
    // Read all
    let (n, body, out) = ask(&off, true, false);
    assert_eq!(n, 1);
    assert!(body.contains("Read all: off -> on") && body.contains("-> Read"), "{body:?}");
    let read = applied(&off, &out.unwrap()[0]);
    assert_eq!(rw(&read), (true, false));
    assert!(read.enabled && read.vault(V).served && read.mode(V) == Mode::Read);
    // Write all (from Read): Edit mode, every reading and writing tool on
    let (n, body, out) = ask(&read, true, true);
    assert_eq!(n, 1);
    assert!(body.contains("Write all: off -> on") && body.contains("Read -> Edit"), "{body:?}");
    let both = applied(&read, &out.unwrap()[0]);
    assert_eq!(rw(&both), (true, true));
    assert_eq!(both.mode(V), Mode::Edit);
    // Write all straight from off turns Read on with it
    let (_, body, out) = ask(&off, true, true);
    assert!(body.contains("Read all: off -> on") && body.contains("Write all: off -> on"), "{body:?}");
    assert_eq!(rw(&applied(&off, &out.unwrap()[0])), (true, true));
    // Read off turns Write off too: the vault is no longer served
    let (n, body, out) = ask(&both, false, false);
    assert_eq!(n, 1);
    assert!(body.contains("Read all: on -> off") && body.contains("Write all: on -> off"), "{body:?}");
    let none = applied(&both, &out.unwrap()[0]);
    assert_eq!(rw(&none), (false, false));
    assert!(!none.vault(V).served);
    // write without read is read and write
    assert_eq!(
        validate(Change::Access { vault: V.into(), read: false, write: true }),
        Ok(Change::Access { vault: V.into(), read: true, write: true })
    );
    // Read all on a served Suggest vault with a reading tool off: turns the tool back on
    let a = full();
    assert_eq!(rw(&a), (false, false), "a tool off is not \"all\"");
    let (_, body, out) = ask(&a, true, false);
    assert!(body.contains("ui_show") && body.contains("Suggest -> Read"), "{body:?}");
    assert!(applied(&a, &out.unwrap()[0]).vault(V).tools_off.is_empty());
}

#[test]
fn page_report_has_token_state_not_token() {
    let a = full();
    let r = report(&a, V);
    assert_eq!(r["tcp"]["tokenSet"], true);
    assert!(r["tcp"].get("tokenCreated").is_some());
    assert!(!r.to_string().contains(&"ab".repeat(32)));
}
