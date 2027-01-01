// SPDX-License-Identifier: GPL-3.0-or-later
/*! agent-ux: the permission mode of a chat session (the composer's "Ask first / Auto edit / Read
only" picker, PR #648 item 6).

- Ask first (`ask`, every session's default): the Agent's Settings policy as it is; every call it
  does not allow is asked about inline (perm.rs).
- Read only (`read`): the policy capped at mcp-core Mode::Read (permanent chat grants included),
  no command allowlist, and a write tool is refused at once — it is NOT asked about inline, so a
  click cannot let a write through.
- Auto edit (`edit`): the policy raised to Mode::Edit, so note_edit / note_create / canvas_edit
  run without a card. Everything else still holds: switched-off tools, the include/exclude
  folders, the command allowlist, the sessions folder write protection and the File recovery
  snapshot rule — a call outside them still pauses for the inline card ("pauses if anything looks
  unsafe").

SECURITY: a mode lives only in this process, per (vault, session), set only by
agentchat_session_mode in sess.rs, or by agentchat_session_new from the vault's "Default permission
mode" (Settings › Agent › New chats, cfg::VaultCfg::default_mode in ~/.opensidian.json, never in
the vault, bound to the folder identity); Auto edit — per chat or as that default — is set only
after the native consent window (consent::Kind::AgentChat, default Cancel) with an audit line.
Never read from the session file (a synced or edited file cannot switch a mode), never persisted
per session: after a restart every existing session is Ask first again. Revocable by picking another mode (no consent needed to LOWER it); dropped with
the session on delete.
*/
use opensidian_mcp_core::policy::{tool_spec, Mode, Need, Policy};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChatMode {
    #[default]
    Ask,
    Auto,
    ReadOnly,
}

impl ChatMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ChatMode::Ask => "ask",
            ChatMode::Auto => "edit",
            ChatMode::ReadOnly => "read",
        }
    }

    pub fn parse(s: &str) -> Option<ChatMode> {
        match s {
            "ask" => Some(ChatMode::Ask),
            "edit" => Some(ChatMode::Auto),
            "read" => Some(ChatMode::ReadOnly),
            _ => None,
        }
    }

    /// does switching from `self` to `to` widen what runs without a card (= needs consent)?
    pub fn needs_consent(self, to: ChatMode) -> bool {
        to == ChatMode::Auto && self != ChatMode::Auto
    }
}

/// a tool that changes the vault or runs a command (above Read, or the command allowlist)
pub fn writes(tool: &str) -> bool {
    match tool_spec(tool).map(|s| s.need) {
        Some(Need::Mode(m)) => m > Mode::Read,
        Some(Need::Allowlist) => true,
        Some(Need::Always) => false,
        // unknown: treat as a write (refused in Read only)
        None => true,
    }
}

/// the policy a call of a session in mode `m` is checked against; `base` = cfg::Cfg::policy
/// (Settings + permanent grants)
pub fn apply(base: Policy, m: ChatMode) -> Policy {
    let mut p = base;
    match m {
        ChatMode::Ask => {}
        ChatMode::ReadOnly => {
            p.mode = Mode::Read;
            p.command_allowlist.clear();
        }
        ChatMode::Auto => p.mode = p.mode.max(Mode::Edit),
    }
    p
}

/// may a refused call of `tool` be asked about inline in mode `m`? (Read only: never a write)
pub fn may_ask(m: ChatMode, tool: &str) -> bool {
    !(m == ChatMode::ReadOnly && writes(tool))
}

/// may the model be offered `tool` in mode `m`? (Read only offers no write tool)
pub fn offers(m: ChatMode, tool: &str) -> bool {
    m != ChatMode::ReadOnly || tool == super::tools::NOTIFY || !writes(tool)
}

/// the modes of this process: (vault id, session path) -> mode; absent = Ask first
#[derive(Default)]
pub struct Modes(Mutex<HashMap<(String, String), ChatMode>>);

impl Modes {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), ChatMode>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn get(&self, vault: &str, session: &str) -> ChatMode {
        self.lock().get(&(vault.to_string(), session.to_string())).copied().unwrap_or_default()
    }
    pub fn set(&self, vault: &str, session: &str, m: ChatMode) {
        let k = (vault.to_string(), session.to_string());
        if m == ChatMode::Ask {
            self.lock().remove(&k);
        } else {
            self.lock().insert(k, m);
        }
    }
    pub fn drop_session(&self, vault: &str, session: &str) {
        self.lock().remove(&(vault.to_string(), session.to_string()));
    }
}

static MODES: LazyLock<Modes> = LazyLock::new(Modes::default);

pub fn modes() -> &'static Modes {
    &MODES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_round_trip_and_only_auto_edit_needs_consent() {
        for m in [ChatMode::Ask, ChatMode::Auto, ChatMode::ReadOnly] {
            assert_eq!(ChatMode::parse(m.as_str()), Some(m));
        }
        assert_eq!(ChatMode::parse("always"), None);
        assert_eq!(ChatMode::parse("Edit"), None);
        assert!(ChatMode::Ask.needs_consent(ChatMode::Auto));
        assert!(ChatMode::ReadOnly.needs_consent(ChatMode::Auto));
        assert!(!ChatMode::Auto.needs_consent(ChatMode::Auto), "already on");
        assert!(!ChatMode::Auto.needs_consent(ChatMode::Ask), "revoking needs no consent");
        assert!(!ChatMode::Ask.needs_consent(ChatMode::ReadOnly));
    }

    #[test]
    fn read_only_caps_grants_and_never_asks_about_a_write() {
        let mut base = Policy::default();
        base.mode = Mode::Edit; // e.g. a permanent "Mode Edit" chat grant
        base.command_allowlist.insert("app:reload".into());
        let p = apply(base.clone(), ChatMode::ReadOnly);
        assert_eq!(p.mode, Mode::Read);
        assert!(p.command_allowlist.is_empty());
        for w in ["note_edit", "note_create", "canvas_edit", "command_run", "note_propose_edit", "no_such_tool"] {
            assert!(writes(w), "{w}");
            assert!(!may_ask(ChatMode::ReadOnly, w), "{w} must not be askable in Read only");
            assert!(!offers(ChatMode::ReadOnly, w), "{w} must not be offered in Read only");
            assert!(may_ask(ChatMode::Ask, w) && may_ask(ChatMode::Auto, w));
        }
        for r in ["note_read", "vault_search", "vault_list"] {
            assert!(!writes(r) && may_ask(ChatMode::ReadOnly, r) && offers(ChatMode::ReadOnly, r));
        }
        assert!(offers(ChatMode::ReadOnly, super::super::tools::NOTIFY));
    }

    #[test]
    fn auto_edit_raises_only_the_mode_and_ask_first_is_the_settings_policy() {
        let mut base = Policy::default();
        base.mode = Mode::Read;
        base.disabled_tools.insert("canvas_edit".into());
        let a = apply(base.clone(), ChatMode::Auto);
        assert_eq!(a.mode, Mode::Edit);
        assert_eq!(a.disabled_tools, base.disabled_tools, "a switched-off tool stays off (asked inline)");
        assert_eq!(a.include, base.include);
        assert_eq!(a.exclude, base.exclude);
        assert_eq!(apply(base.clone(), ChatMode::Ask), base);
    }

    #[test]
    fn modes_are_per_vault_and_session_default_ask_and_dropped() {
        let t = Modes::default();
        assert_eq!(t.get("v1", "agent/a.md"), ChatMode::Ask);
        t.set("v1", "agent/a.md", ChatMode::Auto);
        assert_eq!(t.get("v1", "agent/a.md"), ChatMode::Auto);
        assert_eq!(t.get("v1", "agent/b.md"), ChatMode::Ask, "another session");
        assert_eq!(t.get("v2", "agent/a.md"), ChatMode::Ask, "another vault");
        t.set("v1", "agent/a.md", ChatMode::Ask);
        assert_eq!(t.get("v1", "agent/a.md"), ChatMode::Ask, "revoked");
        t.set("v1", "agent/a.md", ChatMode::ReadOnly);
        t.drop_session("v1", "agent/a.md");
        assert_eq!(t.get("v1", "agent/a.md"), ChatMode::Ask, "dropped with the session");
    }
}
