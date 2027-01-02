// SPDX-License-Identifier: GPL-3.0-or-later
//! Who wrote a message. An [`Author`] is built by the app from the channel a
//! call came in on (the window, the built-in chat, an MCP session). There is
//! no way to build one from tool arguments.

/// `author-id` of the user of this app.
pub const USER_ID: &str = "user:local";
/// Agent name of the built-in chat. An MCP client can never have it.
pub const BUILTIN_AGENT: &str = "opensidian";
/// Longest agent name kept, in characters.
const NAME_MAX: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    User,
    Agent { name: String, model: Option<String> },
}

impl Author {
    /// The user, through the window.
    pub fn user() -> Author {
        Author { kind: Kind::User }
    }

    /// The built-in agent chat; `model` is the one configured for this request.
    pub fn builtin(model: Option<&str>) -> Author {
        let model = model.map(clean).filter(|m| !m.is_empty());
        Author { kind: Kind::Agent { name: BUILTIN_AGENT.into(), model } }
    }

    /// An agent connected through MCP, by the client name of its session. The
    /// app does not know its model, so none is recorded.
    pub fn mcp(client: &str) -> Author {
        let mut name: String = clean(client).chars().take(NAME_MAX).collect();
        if name.is_empty() {
            name = "mcp".into();
        }
        // a client that calls itself like the built-in agent is not it: compared
        // without case, accents and invisible characters
        if opensidian_mcp_core::paths::fold_name(&name).trim() == BUILTIN_AGENT {
            name = format!("mcp-{BUILTIN_AGENT}");
        }
        Author { kind: Kind::Agent { name, model: None } }
    }

    pub fn is_user(&self) -> bool {
        self.kind == Kind::User
    }

    /// The label in `author`.
    pub fn label(&self) -> &'static str {
        match self.kind {
            Kind::User => "user",
            Kind::Agent { .. } => "agent",
        }
    }

    /// The value of `author-id`: what the code compares.
    pub fn id(&self) -> String {
        match &self.kind {
            Kind::User => USER_ID.into(),
            Kind::Agent { name, .. } => format!("agent:{name}"),
        }
    }

    pub fn model(&self) -> Option<&str> {
        match &self.kind {
            Kind::Agent { model, .. } => model.as_deref(),
            Kind::User => None,
        }
    }
}

/// One line, no control characters.
fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string()
}

/// Does the app know this `author-id`? Everything else (missing, another
/// prefix, another user) is shown and marked as unverified.
pub fn is_known(author_id: Option<&str>) -> bool {
    match author_id {
        Some(USER_ID) => true,
        Some(s) => s.strip_prefix("agent:").is_some_and(|n| !n.trim().is_empty()),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_author_ids() {
        assert_eq!(Author::user().id(), "user:local");
        assert_eq!(Author::user().model(), None);
        let a = Author::builtin(Some("minimax-m2"));
        assert_eq!((a.label(), a.id().as_str(), a.model()), ("agent", "agent:opensidian", Some("minimax-m2")));
        let m = Author::mcp("claude-code");
        assert_eq!((m.label(), m.id().as_str(), m.model()), ("agent", "agent:claude-code", None));
    }

    #[test]
    fn comments_author_mcp_client_cannot_be_the_builtin_agent_or_the_user() {
        for n in ["opensidian", "OpenSidian", " opensidian ", "open\u{200b}sidian", "opensidian\n"] {
            let a = Author::mcp(n);
            assert_ne!(a.id(), Author::builtin(None).id(), "{n:?}");
        }
        for n in ["user:local", "", "\n", "local"] {
            let a = Author::mcp(n);
            assert!(!a.is_user());
            assert!(a.id().starts_with("agent:") && a.id().len() > 6, "{n:?} -> {}", a.id());
        }
    }

    #[test]
    fn comments_author_unknown_ids_are_unverified() {
        assert!(is_known(Some("user:local")) && is_known(Some("agent:x")));
        for s in [None, Some(""), Some("user:bob"), Some("key:abc"), Some("agent:"), Some("USER:LOCAL")] {
            assert!(!is_known(s), "{s:?}");
        }
    }
}
