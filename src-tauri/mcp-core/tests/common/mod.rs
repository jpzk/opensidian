// SPDX-License-Identifier: GPL-3.0-or-later
//! Test harness: one agent session talking JSON-RPC to a
//! `protocol::Server` running the real tools against a `MemHost`.
#![allow(dead_code)]

use opensidian_mcp_core::exec::VaultTools;
use opensidian_mcp_core::host::MemHost;
use opensidian_mcp_core::policy::{Mode, Policy};
use opensidian_mcp_core::protocol::{validate_args, Server};
use opensidian_mcp_core::tools::tool_definition;
use serde_json::{json, Value};

pub struct Agent {
    pub server: Server<VaultTools>,
    pub tools: VaultTools,
    pub host: MemHost,
    next_id: i64,
}

impl Agent {
    pub fn new(mode: Mode, host: MemHost) -> Agent {
        Agent::with_policy(Policy::with_mode(mode), host)
    }

    pub fn with_policy(policy: Policy, host: MemHost) -> Agent {
        let tools = VaultTools::new();
        Agent::join(policy, host, tools, "s1")
    }

    /// Another session on the same vault state.
    pub fn join(policy: Policy, host: MemHost, tools: VaultTools, session: &str) -> Agent {
        let server = Server::for_vault(session, policy, tools.clone());
        let mut a = Agent { server, tools, host, next_id: 1 };
        let r = a.rpc(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
            "protocolVersion":"2025-11-25","capabilities":{},
            "clientInfo":{"name":"claude-code","version":"1"}}}));
        assert!(r[0].get("result").is_some(), "{r:?}");
        assert!(a.rpc(json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_empty());
        a
    }

    /// Send one JSON-RPC message as a line; parse every line that comes back.
    pub fn rpc(&mut self, msg: Value) -> Vec<Value> {
        self.server
            .handle_line(&mut self.host, &msg.to_string())
            .into_iter()
            .map(|l| {
                assert!(!l.contains('\n'), "output line has a newline");
                serde_json::from_str(&l).unwrap()
            })
            .collect()
    }

    /// `tools/call` through the server; returns the `result` object.
    pub fn call(&mut self, name: &str, args: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let mut out = self.rpc(json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":name,"arguments":args}}));
        let resp = out.pop().expect("a response");
        assert_eq!(resp["id"], id);
        resp.get("result").cloned().unwrap_or_else(|| panic!("JSON-RPC error: {resp}"))
    }

    /// A successful call: checks the result shape and the tool's
    /// outputSchema, returns `structuredContent`.
    pub fn ok(&mut self, name: &str, args: Value) -> Value {
        let r = self.call(name, args);
        assert_eq!(r["isError"], false, "{name} failed: {}", r["content"][0]["text"]);
        let sc = r["structuredContent"].clone();
        let def = tool_definition(name).unwrap();
        validate_args(&def["outputSchema"], &sc).unwrap_or_else(|e| panic!("{name} output: {e}: {sc}"));
        let first: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap()).unwrap();
        if r["content"].as_array().unwrap().len() == 1 {
            assert_eq!(first, sc, "text block must be the same JSON");
        }
        sc
    }

    /// A refused call: returns the error text.
    pub fn err(&mut self, name: &str, args: Value) -> String {
        let r = self.call(name, args);
        assert_eq!(r["isError"], true, "{name} should fail: {r}");
        assert!(r.get("structuredContent").is_none());
        r["content"][0]["text"].as_str().unwrap().to_string()
    }

    /// The whole `result` of a successful call (for data blocks).
    pub fn raw(&mut self, name: &str, args: Value) -> Value {
        let r = self.call(name, args);
        assert_eq!(r["isError"], false, "{name} failed: {}", r["content"][0]["text"]);
        r
    }

    pub fn tool_names(&mut self) -> Vec<String> {
        let id = self.next_id;
        self.next_id += 1;
        let r = self.rpc(json!({"jsonrpc":"2.0","id":id,"method":"tools/list"}));
        r[0]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }

    pub fn text(&self, path: &str) -> String {
        self.host.text(path).unwrap_or_else(|| panic!("no file {path}")).to_string()
    }

    pub fn hash(&self, path: &str) -> String {
        opensidian_mcp_core::hunks::content_hash(&self.text(path))
    }
}

pub fn vault() -> MemHost {
    MemHost::new()
        .with("Welcome.md", "# Welcome\n\nHello world. See [[Plan]].\n\n## Next\n\nTodo #work\n")
        .with("Projects/Plan.md", "---\nstatus: draft\ntags: [a]\n---\n# Plan\n\nShip the world.\n\n## Risks\n\nNone yet.\n")
        .with("Private/Diary.md", "# Diary\n\nsecret world\n")
        .with("Boards/Map.canvas", r#"{"nodes":[{"id":"a","type":"text","text":"Start","x":0,"y":0,"width":200,"height":100}],"edges":[]}"#)
}
