// SPDX-License-Identifier: GPL-3.0-or-later
/* Agent access: every change the Settings page (or any page JS) asks for is shown in the
   native Agent dialog as before -> after and written only on its Allow. These tests use only
   the API that existed before the rule (cfg::set_with, cfg::Change, the question body), so
   they also build on the previous base and show what it did not ask. */
use super::cfg::*;
use serde_json::json;
use std::cell::Cell;

const V: &str = "0123456789abcdef0123456789abcdef";
const FA: &str = "11:22";
const PATH: &str = "/my/vault A";

/// a served vault with something in every field
fn full() -> Access {
    Access::from_cfg(&json!({KEY: {"enabled": true, "vaults": {V: {
        "folder": FA, "served": true, "mode": "suggest",
        "toolsOff": ["ui_show"], "commands": ["graph:open"],
        "include": ["Projects"], "exclude": ["Private"],
        "tcp": {"on": true, "port": 47300, "token": "ab".repeat(32), "hosts": ["a.ts.net"], "origins": []}
    }}}}))
}

fn with_tcp(on: bool, bind: &str, network: bool) -> Access {
    let mut a = full();
    let va = a.vaults.get_mut(V).unwrap();
    va.tcp.on = on;
    va.tcp.bind = bind.into();
    va.tcp.network = network;
    a
}

/// (what, stored, change, text the question must show) — one row per page change, up AND down
fn cases() -> Vec<(&'static str, Access, Change, Vec<&'static str>)> {
    let v = || V.to_string();
    vec![
        ("master on", Access::default(), Change::Enabled(true), vec!["off -> on"]),
        ("master off", full(), Change::Enabled(false), vec!["on -> off"]),
        ("served on", Access::default(), Change::Served { vault: v(), on: true }, vec!["no -> yes"]),
        ("served off", full(), Change::Served { vault: v(), on: false }, vec!["yes -> no"]),
        ("mode up", full(), Change::Mode { vault: v(), mode: "edit".into() }, vec!["Suggest -> Edit"]),
        ("mode down", full(), Change::Mode { vault: v(), mode: "read".into() }, vec!["Suggest -> Read"]),
        ("tool on", full(), Change::Tool { vault: v(), tool: "ui_show".into(), on: true }, vec!["ui_show", "off -> on"]),
        ("tool off", full(), Change::Tool { vault: v(), tool: "note_read".into(), on: false }, vec!["note_read", "on -> off"]),
        (
            "command added",
            full(),
            Change::Commands { vault: v(), ids: vec!["graph:open".into(), "graph:open-local".into()] },
            vec!["\"graph:open\" -> \"graph:open\", \"graph:open-local\""],
        ),
        ("command removed", full(), Change::Commands { vault: v(), ids: vec![] }, vec!["\"graph:open\" -> (none)"]),
        (
            "exclude removed",
            full(),
            Change::Folders { vault: v(), include: vec!["Projects".into()], exclude: vec![] },
            vec!["\"Private\" -> (none)"],
        ),
        (
            "include added",
            full(),
            Change::Folders { vault: v(), include: vec!["Projects".into(), "Areas".into()], exclude: vec!["Private".into()] },
            vec!["\"Projects\" -> \"Projects\", \"Areas\""],
        ),
        ("tcp off", full(), Change::TcpOn { vault: v(), on: false }, vec!["on -> off"]),
        ("tcp on", with_tcp(false, "127.0.0.1", false), Change::TcpOn { vault: v(), on: true }, vec!["off -> on", "127.0.0.1"]),
        ("tcp port", full(), Change::TcpPort { vault: v(), port: Some(47301) }, vec!["47300 -> 47301"]),
        ("tcp port auto", full(), Change::TcpPort { vault: v(), port: None }, vec!["47300 -> auto"]),
        (
            "tcp network",
            full(),
            Change::TcpBind { vault: v(), addr: "100.64.1.2".into(), network: true },
            vec!["\"127.0.0.1\" -> \"100.64.1.2\"", "reachable from the network"],
        ),
        (
            "tcp loopback",
            with_tcp(true, "100.64.1.2", true),
            Change::TcpBind { vault: v(), addr: "127.0.0.1".into(), network: false },
            vec!["\"100.64.1.2\" -> \"127.0.0.1\""],
        ),
        ("token", full(), Change::TcpToken { vault: v(), token: new_token() }, vec!["token"]),
        (
            "host added",
            full(),
            Change::TcpAllow { vault: v(), hosts: vec!["a.ts.net".into(), "b.ts.net".into()], origins: vec![] },
            vec!["\"a.ts.net\" -> \"a.ts.net\", \"b.ts.net\""],
        ),
        ("host removed", full(), Change::TcpAllow { vault: v(), hosts: vec![], origins: vec![] }, vec!["\"a.ts.net\" -> (none)"]),
    ]
}

#[test]
fn page_every_change_asks_once_and_cancel_writes_nothing() {
    let mut silent = Vec::new();
    for (what, stored, c, _) in cases() {
        let asked = Cell::new(0);
        let out = set_with(&stored, c.clone(), PATH, V, |_, _| {
            asked.set(asked.get() + 1);
            false
        });
        if asked.get() != 1 {
            silent.push(what);
        }
        assert_eq!(out, Ok(None), "{what}: Cancel writes nothing");
        // Allow lets exactly the (validated) change through
        let out = set_with(&stored, c.clone(), PATH, V, |_, _| true);
        assert_eq!(out, Ok(Some(validate(c).unwrap())), "{what}: Allow writes it");
    }
    assert!(silent.is_empty(), "written without the native question: {silent:?}");
}

#[test]
fn page_question_shows_the_vault_and_before_after() {
    for (what, stored, c, want) in cases() {
        let body = std::cell::RefCell::new(String::new());
        let _ = set_with(&stored, c.clone(), PATH, V, |_, q| {
            *body.borrow_mut() = q.body().to_string();
            false
        });
        let body = body.into_inner();
        assert!(body.contains(PATH), "{what}: names the vault: {body:?}");
        for w in want {
            assert!(body.contains(w), "{what}: shows {w:?}: {body:?}");
        }
        if let Change::TcpToken { token, .. } = &c {
            assert!(!body.contains(token.expose()), "{what}: the token itself is never in the question");
        }
    }
}

#[test]
fn page_cannot_bind_an_entry() {
    // Bind is Rust's own bookkeeping (first boot, a new folder at the path), never a page change
    let c = Change::Bind { vault: V.into(), folder: "99:1".into() };
    let asked = Cell::new(false);
    let out = set_with(&full(), c, PATH, V, |_, _| {
        asked.set(true);
        true
    });
    assert!(out.is_err(), "a Bind from the page is refused: {out:?}");
    assert!(!asked.get(), "refused before anything is asked");
}

/// the bodies of every #[tauri::command] fn in main.rs: (name, signature line)
fn commands(src: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut lines = src.lines();
    while let Some(l) = lines.next() {
        if l.trim() == "#[tauri::command]" {
            for s in lines.by_ref() {
                if let Some(i) = s.find("fn ") {
                    let name: String = s[i + 3..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                    out.push((name, s.to_string()));
                    break;
                }
            }
        }
    }
    out
}

#[test]
fn page_never_gets_the_token() {
    let main = include_str!("../main.rs");
    let cfg = include_str!("cfg.rs");
    let ui = include_str!("../../../ui/agent.js");
    let agent: Vec<_> = commands(main).into_iter().filter(|(n, _)| n.starts_with("agent_")).collect();
    assert!(agent.len() >= 4, "found the agent commands: {agent:?}");
    for (name, sig) in &agent {
        // what a command returns is what the page gets: never a bare string / secret
        for bad in ["Option<String>", "-> String", "Result<String", "Secret"] {
            assert!(!sig.contains(bad), "{name} could hand a token to the page: {sig}");
        }
    }
    assert!(!agent.iter().any(|(n, _)| n == "agent_token"), "no command returns the token");
    assert!(!cfg.contains("fn page_token"), "no helper copies the token out for the page");
    assert!(!ui.contains("\"agent_token\""), "the page never asks for the token");
}
