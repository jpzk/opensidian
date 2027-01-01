// SPDX-License-Identifier: GPL-3.0-or-later
//! Modes and policy (design/mcp-design.md §12.1, §13.1).
//!
//! The vault's [`Policy`] alone decides which tools an agent sees: the tool
//! list is computed from it, never from per-connection state, and every
//! call is checked against it again (the user may have lowered the mode
//! since `tools/list`). A refusal names the mode the tool needs so the
//! agent can tell the user what to change.
//!
//! Also here: the folder include/exclude filter (exclude wins, compared by
//! path components, case- and normalisation-insensitive for excludes) and
//! the per-session rate limits on reads and on proposals.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fmt;

use crate::paths::{fold_name, VaultPath};

/// The three modes of §12.1, ordered: each includes the one before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mode {
    Read,
    Suggest,
    Edit,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Read => "read",
            Mode::Suggest => "suggest",
            Mode::Edit => "edit",
        }
    }

    /// Human label, used in refusal messages ("needs Suggest mode").
    pub fn label(self) -> &'static str {
        match self {
            Mode::Read => "Read",
            Mode::Suggest => "Suggest",
            Mode::Edit => "Edit",
        }
    }

    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "read" => Some(Mode::Read),
            "suggest" => Some(Mode::Suggest),
            "edit" => Some(Mode::Edit),
            _ => None,
        }
    }
}

/// Suggest is the default mode (§12.1).
impl Default for Mode {
    fn default() -> Mode {
        Mode::Suggest
    }
}

/// What a tool needs to be offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// At least this mode.
    Mode(Mode),
    /// `command_run`: a non-empty command allowlist, independent of mode.
    Allowlist,
    /// Offered in every mode (`provenance_claim`, `agent_inbox_wait`).
    Always,
}

/// Which per-session budget a call draws from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RateClass {
    /// Calls that return note or canvas content.
    Read,
    /// Proposals, comments and direct edits: anything that asks the user
    /// to look at or live with a change.
    Proposal,
    /// `provenance_claim`: cheap, but each one is held for the claim
    /// window, so it has its own budget ([`CLAIM_LIMIT`]).
    Claim,
    /// Not rate limited here (ui_show is paced by the UI, inbox waits by
    /// their timeout).
    None,
}

/// Static facts about one tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSpec {
    pub name: &'static str,
    pub need: Need,
    pub rate: RateClass,
}

const fn t(name: &'static str, need: Need, rate: RateClass) -> ToolSpec {
    ToolSpec { name, need, rate }
}

use Need::{Allowlist, Always};
const READ: Need = Need::Mode(Mode::Read);
const SUGGEST: Need = Need::Mode(Mode::Suggest);
const EDIT: Need = Need::Mode(Mode::Edit);

/// The 28 tools of §12, in the design's order (§12.3–§12.7).
pub const TOOLS: [ToolSpec; 28] = [
    // §12.3 Read mode (12)
    t("vault_search", READ, RateClass::Read),
    t("vault_list", READ, RateClass::Read),
    t("note_outline", READ, RateClass::Read),
    t("note_read", READ, RateClass::Read),
    t("note_links", READ, RateClass::Read),
    t("vault_problems", READ, RateClass::Read),
    t("vault_changes", READ, RateClass::Read),
    t("canvas_read", READ, RateClass::Read),
    t("workspace_state", READ, RateClass::None),
    t("ui_show", READ, RateClass::None),
    t("comment_list", READ, RateClass::Read),
    t("comment_read", READ, RateClass::Read),
    // §12.4 Suggest mode adds (10)
    t("note_propose_edit", SUGGEST, RateClass::Proposal),
    t("note_propose_create", SUGGEST, RateClass::Proposal),
    t("note_propose_move", SUGGEST, RateClass::Proposal),
    t("note_propose_props", SUGGEST, RateClass::Proposal),
    t("canvas_propose", SUGGEST, RateClass::Proposal),
    t("note_comment", SUGGEST, RateClass::Proposal),
    t("comment_reply", SUGGEST, RateClass::Proposal),
    t("comment_edit", SUGGEST, RateClass::Proposal),
    t("proposal_status", SUGGEST, RateClass::None),
    t("proposal_withdraw", SUGGEST, RateClass::None),
    // §12.5 Edit mode adds (3)
    t("note_edit", EDIT, RateClass::Proposal),
    t("note_create", EDIT, RateClass::Proposal),
    t("canvas_edit", EDIT, RateClass::Proposal),
    // §12.6 own allowlist (1)
    t("command_run", Allowlist, RateClass::None),
    // §12.7 every mode (2)
    t("provenance_claim", Always, RateClass::Claim),
    t("agent_inbox_wait", Always, RateClass::None),
];

/// The comment tools (#781). Not there while the vault has comments switched off.
pub const COMMENT_TOOLS: [&str; 5] = ["comment_list", "comment_read", "note_comment", "comment_reply", "comment_edit"];

pub fn tool_spec(name: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|s| s.name == name)
}

/// Why a call was refused. `Display` gives the text for the `isError`
/// result; it always says what the user would have to change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    UnknownTool(String),
    /// The tool needs a higher mode than the vault is set to.
    NeedsMode { tool: String, needs: Mode, current: Mode },
    /// The user switched this tool off in Settings.
    ToolDisabled(String),
    /// `command_run` with an empty allowlist.
    NoCommandsAllowed,
    /// `command_run` with an id not on the allowlist.
    CommandNotAllowed(String),
    /// The path is outside the folders the user shares.
    PathExcluded(String),
    RateLimited { class: RateClass, retry_after_ms: u64 },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::UnknownTool(t) => write!(f, "unknown tool `{t}`"),
            Refusal::NeedsMode { tool, needs, current } => write!(
                f,
                "`{tool}` needs {} mode; this vault is in {} mode. Only the user can change the mode (Settings › MCP).",
                needs.label(),
                current.label()
            ),
            Refusal::ToolDisabled(t) => write!(
                f,
                "`{t}` is switched off for this vault (Settings › MCP)."
            ),
            Refusal::NoCommandsAllowed => write!(
                f,
                "`command_run` needs commands on the allowlist; the allowlist is empty (Settings › MCP)."
            ),
            Refusal::CommandNotAllowed(id) => write!(
                f,
                "command `{id}` is not on the allowlist (Settings › MCP)."
            ),
            Refusal::PathExcluded(p) => write!(
                f,
                "`{p}` is in a folder this vault does not share with agents."
            ),
            Refusal::RateLimited { class, retry_after_ms } => {
                let what = match class {
                    RateClass::Read => "reads",
                    RateClass::Proposal => "proposals",
                    RateClass::Claim => "claims",
                    RateClass::None => "calls",
                };
                write!(
                    f,
                    "too many {what} in this session; retry after {} s.",
                    retry_after_ms.div_ceil(1000)
                )
            }
        }
    }
}

impl std::error::Error for Refusal {}

/// `max` events per sliding `window_ms`. `max == 0` means unlimited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimit {
    pub max: u32,
    pub window_ms: u64,
}

impl RateLimit {
    pub const UNLIMITED: RateLimit = RateLimit { max: 0, window_ms: 0 };
}

/// `provenance_claim` budget per session: a hook claims each write once,
/// so this is far above real use.
pub const CLAIM_LIMIT: RateLimit = RateLimit { max: 60, window_ms: 60_000 };

/// One vault's agent-access policy, as set in Settings › Agent access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub mode: Mode,
    /// Command-palette ids `command_run` may run. Empty by default.
    pub command_allowlist: BTreeSet<String>,
    /// Tools the user switched off (per-tool switch).
    pub disabled_tools: BTreeSet<String>,
    /// If non-empty, only these folders (and their contents) are shared.
    pub include: Vec<VaultPath>,
    /// Never shared, even inside an included folder. Exclude wins.
    pub exclude: Vec<VaultPath>,
    pub read_limit: RateLimit,
    pub proposal_limit: RateLimit,
    /// "Allow once" of a refused path: exactly this path (and what is under
    /// it) is visible for the one call it was granted for. Never set in a
    /// stored policy.
    pub once_path: Option<VaultPath>,
    /// The vault has comments switched off (a core plugin): the comment
    /// tools do not exist. No mode, switch or grant brings them back, and a
    /// call is not asked about.
    pub comments_off: bool,
}

impl Default for Policy {
    fn default() -> Policy {
        Policy {
            mode: Mode::default(),
            command_allowlist: BTreeSet::new(),
            disabled_tools: BTreeSet::new(),
            include: Vec::new(),
            exclude: Vec::new(),
            // generous for real work, but a mass read is slowed down and
            // shows up in the activity feed
            read_limit: RateLimit { max: 120, window_ms: 60_000 },
            proposal_limit: RateLimit { max: 30, window_ms: 60_000 },
            once_path: None,
            comments_off: false,
        }
    }
}

impl Policy {
    pub fn with_mode(mode: Mode) -> Policy {
        Policy { mode, ..Policy::default() }
    }

    /// Would `spec` be offered under this policy (ignoring paths)?
    fn offers(&self, spec: &ToolSpec) -> Result<(), Refusal> {
        if self.comments_off && COMMENT_TOOLS.contains(&spec.name) {
            return Err(Refusal::UnknownTool(spec.name.to_string()));
        }
        match spec.need {
            Need::Mode(m) if self.mode < m => {
                return Err(Refusal::NeedsMode {
                    tool: spec.name.to_string(),
                    needs: m,
                    current: self.mode,
                })
            }
            Need::Allowlist if self.command_allowlist.is_empty() => {
                return Err(Refusal::NoCommandsAllowed)
            }
            _ => {}
        }
        if self.disabled_tools.contains(spec.name) {
            return Err(Refusal::ToolDisabled(spec.name.to_string()));
        }
        Ok(())
    }

    /// The names `tools/list` returns, in §12 order. Depends on the policy
    /// only.
    pub fn allowed_tools(&self) -> Vec<&'static str> {
        TOOLS
            .iter()
            .filter(|s| self.offers(s).is_ok())
            .map(|s| s.name)
            .collect()
    }

    /// Call-time check of the tool itself.
    pub fn check_tool(&self, name: &str) -> Result<&'static ToolSpec, Refusal> {
        let spec = tool_spec(name).ok_or_else(|| Refusal::UnknownTool(name.to_string()))?;
        self.offers(spec)?;
        Ok(spec)
    }

    /// Call-time check for `command_run(id)`.
    pub fn check_command(&self, id: &str) -> Result<(), Refusal> {
        self.check_tool("command_run")?;
        if self.command_allowlist.contains(id) {
            Ok(())
        } else {
            Err(Refusal::CommandNotAllowed(id.to_string()))
        }
    }

    /// Is this file or folder shared with agents? The root is always
    /// visible as a container (see [`dir_listable`](Self::dir_listable)).
    pub fn path_visible(&self, p: &VaultPath) -> bool {
        if self.once_path.as_ref().is_some_and(|o| under_exact(p, o)) {
            return true;
        }
        if self.exclude.iter().any(|e| under_folded(p, e)) {
            return false;
        }
        self.include.is_empty() || self.include.iter().any(|i| under_exact(p, i))
    }

    /// May `vault_list` descend into `dir`? True when the folder is visible
    /// or is an ancestor of an included folder (so the agent can reach it),
    /// and it is not excluded.
    pub fn dir_listable(&self, dir: &VaultPath) -> bool {
        if self.once_path.as_ref().is_some_and(|o| under_exact(dir, o)) {
            return true;
        }
        if self.exclude.iter().any(|e| under_folded(dir, e)) {
            return false;
        }
        self.include.is_empty()
            || self
                .include
                .iter()
                .any(|i| under_exact(dir, i) || under_exact(i, dir))
    }

    pub fn check_path(&self, p: &VaultPath) -> Result<(), Refusal> {
        if self.path_visible(p) {
            Ok(())
        } else {
            Err(Refusal::PathExcluded(p.as_string()))
        }
    }

    pub fn limit_for(&self, class: RateClass) -> RateLimit {
        match class {
            RateClass::Read => self.read_limit,
            RateClass::Proposal => self.proposal_limit,
            RateClass::Claim => CLAIM_LIMIT,
            RateClass::None => RateLimit::UNLIMITED,
        }
    }
}


// ---- a refused call put to the user --------------------------------------------

/// One piece of the smallest change that would have permitted a refused
/// call: what "Allow always" stores and "Allow once" applies to one call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Grant {
    /// raise the vault's mode to this one
    Mode(Mode),
    /// switch this tool back on
    ToolOn(String),
    /// put this command id on the allowlist
    Command(String),
    /// drop this exclude
    Unexclude(VaultPath),
    /// add this path to the include list
    Include(VaultPath),
}

impl Refusal {
    /// May this refusal be put to the user? Only the ones a setting causes.
    /// An unknown tool has nothing to allow; a rate limit is the app's own
    /// brake and is never lifted from a dialog. Matched without a wildcard:
    /// a new variant states its rule here.
    pub fn asks(&self) -> bool {
        match self {
            Refusal::UnknownTool(_) | Refusal::RateLimited { .. } => false,
            Refusal::NeedsMode { .. }
            | Refusal::ToolDisabled(_)
            | Refusal::NoCommandsAllowed
            | Refusal::CommandNotAllowed(_)
            | Refusal::PathExcluded(_) => true,
        }
    }
}

impl Policy {
    /// the excludes that hide `p`
    fn blocking_excludes(&self, p: &VaultPath) -> Vec<VaultPath> {
        self.exclude.iter().filter(|e| under_folded(p, e)).cloned().collect()
    }

    /// The smallest change that permits the refused call of `tool`
    /// (`command` = its command id for `command_run`). Every tool-level
    /// block of the call is covered at once (mode, switch, command), so one
    /// answer is enough. Empty = nothing a setting could allow (no dialog).
    pub fn grants(&self, r: &Refusal, tool: &str, command: Option<&str>) -> Vec<Grant> {
        if !r.asks() {
            return Vec::new();
        }
        match r {
            Refusal::PathExcluded(p) => {
                let Ok(p) = VaultPath::parse(p) else { return Vec::new() };
                let mut g: Vec<Grant> = self.blocking_excludes(&p).into_iter().map(Grant::Unexclude).collect();
                if !self.include.is_empty() && !self.include.iter().any(|i| under_exact(&p, i)) {
                    g.push(Grant::Include(p));
                }
                g
            }
            _ => {
                let Some(spec) = tool_spec(tool) else { return Vec::new() };
                let mut g = Vec::new();
                if let Need::Mode(m) = spec.need {
                    if self.mode < m {
                        g.push(Grant::Mode(m));
                    }
                }
                if self.disabled_tools.contains(spec.name) {
                    g.push(Grant::ToolOn(spec.name.to_string()));
                }
                if spec.need == Need::Allowlist {
                    match command {
                        Some(id) if !id.is_empty() => {
                            if !self.command_allowlist.contains(id) {
                                g.push(Grant::Command(id.to_string()));
                            }
                        }
                        // without an id nothing could be allowed
                        _ => return Vec::new(),
                    }
                }
                g
            }
        }
    }

    /// This policy with `grants` applied for good ("Allow always").
    pub fn with_grants(&self, grants: &[Grant]) -> Policy {
        let mut p = self.clone();
        for g in grants {
            match g {
                Grant::Mode(m) => p.mode = p.mode.max(*m),
                Grant::ToolOn(t) => {
                    p.disabled_tools.remove(t);
                }
                Grant::Command(id) => {
                    p.command_allowlist.insert(id.clone());
                }
                Grant::Unexclude(e) => p.exclude.retain(|x| x != e),
                Grant::Include(i) => {
                    if !p.include.contains(i) {
                        p.include.push(i.clone());
                    }
                }
            }
        }
        p
    }

    /// The policy for ONE call ("Allow once"): mode, switch and command
    /// grants apply; path grants do not touch the folder lists, they make
    /// exactly `once_path` (and what is under it) visible instead.
    pub fn once_with(&self, grants: &[Grant], once_path: Option<&VaultPath>) -> Policy {
        let tool_level: Vec<Grant> = grants
            .iter()
            .filter(|g| matches!(g, Grant::Mode(_) | Grant::ToolOn(_) | Grant::Command(_)))
            .cloned()
            .collect();
        let mut p = self.with_grants(&tool_level);
        if grants.iter().any(|g| matches!(g, Grant::Unexclude(_) | Grant::Include(_))) {
            p.once_path = once_path.cloned();
        }
        p
    }

    /// What "Always deny" stores for this refusal: the tool, plus the
    /// command id, or the exclude that blocked the path (the path itself
    /// when the include list did). None = the refusal never asks.
    pub fn deny_key(&self, r: &Refusal, tool: &str, command: Option<&str>) -> Option<String> {
        if !r.asks() {
            return None;
        }
        Some(match r {
            Refusal::NoCommandsAllowed | Refusal::CommandNotAllowed(_) => match (r, command) {
                (Refusal::CommandNotAllowed(id), _) => format!("{tool}:{id}"),
                (_, Some(id)) if !id.is_empty() => format!("{tool}:{id}"),
                _ => tool.to_string(),
            },
            Refusal::PathExcluded(p) => {
                let vp = VaultPath::parse(p).ok()?;
                match self.blocking_excludes(&vp).first() {
                    Some(e) => format!("{tool}:{}", e.as_string()),
                    None => format!("{tool}:{}", vp.as_string()),
                }
            }
            _ => tool.to_string(),
        })
    }
}

/// Excludes compare loosely (case, NFC/NFD, compatibility forms): matching
/// too much only hides more, which is the safe direction.
fn under_folded(p: &VaultPath, root: &VaultPath) -> bool {
    let (pc, rc) = (p.components(), root.components());
    rc.len() <= pc.len() && pc.iter().zip(rc).all(|(a, b)| a == b || fold_name(a) == fold_name(b))
}

/// Includes compare by NFC + lower case only, so a look-alike folder is
/// not shared by accident.
fn under_exact(p: &VaultPath, root: &VaultPath) -> bool {
    let (pc, rc) = (p.components(), root.components());
    rc.len() <= pc.len() && pc.iter().zip(rc).all(|(a, b)| a == b || nfc_lower(a) == nfc_lower(b))
}

fn nfc_lower(s: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc()
        .normalize(s)
        .to_lowercase()
}

/// Sliding-window counters per (session, class). Time comes from the
/// caller (the host clock), so tests are deterministic.
#[derive(Debug, Default)]
pub struct RateLimiter {
    events: HashMap<(String, RateClass), VecDeque<u64>>,
}

impl RateLimiter {
    pub fn new() -> RateLimiter {
        RateLimiter::default()
    }

    /// Record one call of `class` for `session` at `now_ms` if the budget
    /// allows it; a refused call is not recorded.
    pub fn check_and_record(
        &mut self,
        session: &str,
        class: RateClass,
        limit: RateLimit,
        now_ms: u64,
    ) -> Result<(), Refusal> {
        if class == RateClass::None || limit.max == 0 {
            return Ok(());
        }
        let q = self.events.entry((session.to_string(), class)).or_default();
        while let Some(&front) = q.front() {
            if now_ms.saturating_sub(front) >= limit.window_ms {
                q.pop_front();
            } else {
                break;
            }
        }
        if q.len() as u64 >= limit.max as u64 {
            let oldest = *q.front().expect("non-empty when at the limit");
            let retry_after_ms = (oldest + limit.window_ms).saturating_sub(now_ms).max(1);
            return Err(Refusal::RateLimited { class, retry_after_ms });
        }
        q.push_back(now_ms);
        Ok(())
    }

    /// Forget a session (its connection closed).
    pub fn end_session(&mut self, session: &str) {
        self.events.retain(|(s, _), _| s != session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vp(s: &str) -> VaultPath {
        VaultPath::parse(s).unwrap()
    }

    #[test]
    fn exactly_28_tools_unique() {
        let names: BTreeSet<_> = TOOLS.iter().map(|s| s.name).collect();
        assert_eq!(names.len(), 28);
    }

    #[test]
    fn mode_membership_counts_match_design() {
        let count = |n: Need| TOOLS.iter().filter(|s| s.need == n).count();
        assert_eq!(count(READ), 12);
        assert_eq!(count(SUGGEST), 10);
        assert_eq!(count(EDIT), 3);
        assert_eq!(count(Allowlist), 1);
        assert_eq!(count(Always), 2);
    }

    #[test]
    fn default_mode_is_suggest_and_allowlist_empty() {
        let p = Policy::default();
        assert_eq!(p.mode, Mode::Suggest);
        assert!(p.command_allowlist.is_empty());
        let tools = p.allowed_tools();
        assert_eq!(tools.len(), 12 + 10 + 2);
        assert!(!tools.contains(&"command_run"));
        assert!(!tools.contains(&"note_edit"));
        assert!(tools.contains(&"note_propose_edit"));
    }

    #[test]
    fn read_mode_lists_read_tools_plus_every_mode_tools() {
        let tools = Policy::with_mode(Mode::Read).allowed_tools();
        assert_eq!(tools.len(), 14);
        assert!(tools.contains(&"ui_show"));
        assert!(tools.contains(&"provenance_claim"));
        assert!(tools.contains(&"agent_inbox_wait"));
        assert!(!tools.contains(&"note_propose_edit"));
    }

    #[test]
    fn edit_mode_lists_27_without_allowlist_and_28_with() {
        let mut p = Policy::with_mode(Mode::Edit);
        assert_eq!(p.allowed_tools().len(), 27);
        p.command_allowlist.insert("editor:toggle-bold".into());
        assert_eq!(p.allowed_tools().len(), 28);
        // list order is the design order
        let names: Vec<_> = TOOLS.iter().map(|s| s.name).collect();
        assert_eq!(p.allowed_tools(), names);
    }

    #[test]
    fn command_run_independent_of_mode() {
        let mut p = Policy::with_mode(Mode::Read);
        p.command_allowlist.insert("app:go-back".into());
        assert!(p.allowed_tools().contains(&"command_run"));
        assert!(p.check_command("app:go-back").is_ok());
        assert_eq!(
            p.check_command("app:delete-file"),
            Err(Refusal::CommandNotAllowed("app:delete-file".into()))
        );
    }

    #[test]
    fn command_run_refused_with_empty_allowlist() {
        let p = Policy::with_mode(Mode::Edit);
        assert_eq!(p.check_command("anything"), Err(Refusal::NoCommandsAllowed));
        assert_eq!(p.check_tool("command_run"), Err(Refusal::NoCommandsAllowed));
    }

    #[test]
    fn call_time_check_names_required_mode() {
        let p = Policy::with_mode(Mode::Read);
        let err = p.check_tool("note_propose_edit").unwrap_err();
        assert_eq!(
            err,
            Refusal::NeedsMode {
                tool: "note_propose_edit".into(),
                needs: Mode::Suggest,
                current: Mode::Read
            }
        );
        let msg = err.to_string();
        assert!(msg.contains("Suggest mode"), "{msg}");
        let p = Policy::with_mode(Mode::Suggest);
        assert!(p.check_tool("note_edit").unwrap_err().to_string().contains("Edit mode"));
    }

    #[test]
    fn mode_lowered_after_listing_is_enforced_at_call_time() {
        let mut p = Policy::with_mode(Mode::Edit);
        assert!(p.allowed_tools().contains(&"note_edit"));
        p.mode = Mode::Suggest;
        assert!(p.check_tool("note_edit").is_err());
        assert!(p.check_tool("note_propose_edit").is_ok());
    }

    #[test]
    fn unknown_tool_refused() {
        let p = Policy::with_mode(Mode::Edit);
        assert_eq!(p.check_tool("proposal_accept"), Err(Refusal::UnknownTool("proposal_accept".into())));
    }

    #[test]
    fn no_agent_accept_tool_exists() {
        assert!(TOOLS.iter().all(|s| !s.name.contains("accept")));
    }

    #[test]
    fn per_tool_switch_hides_and_refuses() {
        let mut p = Policy::default();
        p.disabled_tools.insert("vault_search".into());
        assert!(!p.allowed_tools().contains(&"vault_search"));
        assert_eq!(p.check_tool("vault_search"), Err(Refusal::ToolDisabled("vault_search".into())));
        // can switch off even an every-mode tool
        p.disabled_tools.insert("agent_inbox_wait".into());
        assert!(p.check_tool("agent_inbox_wait").is_err());
    }

    #[test]
    fn comments_off_removes_the_comment_tools_and_only_them() {
        let named: Vec<_> = TOOLS.iter().map(|s| s.name).filter(|n| n.contains("comment")).collect();
        assert_eq!(BTreeSet::from(COMMENT_TOOLS), named.into_iter().collect::<BTreeSet<_>>());
        let on = Policy::with_mode(Mode::Edit);
        let off = Policy { comments_off: true, ..on.clone() };
        let want: Vec<_> = on.allowed_tools().into_iter().filter(|n| !COMMENT_TOOLS.contains(n)).collect();
        assert_eq!(off.allowed_tools(), want);
        for t in COMMENT_TOOLS {
            assert!(on.check_tool(t).is_ok());
            let granted = off.with_grants(&[Grant::Mode(Mode::Edit), Grant::ToolOn(t.to_string())]);
            for p in [&off, &granted] {
                let r = p.check_tool(t).unwrap_err();
                assert_eq!(r, Refusal::UnknownTool(t.to_string()));
                assert!(!r.asks(), "{t}");
            }
        }
    }

    #[test]
    fn mode_parse_and_order() {
        assert!(Mode::Read < Mode::Suggest && Mode::Suggest < Mode::Edit);
        for m in [Mode::Read, Mode::Suggest, Mode::Edit] {
            assert_eq!(Mode::parse(m.as_str()), Some(m));
        }
        assert_eq!(Mode::parse("Edit"), None);
    }

    #[test]
    fn exclude_hides_folder_by_components() {
        let mut p = Policy::default();
        p.exclude.push(vp("Private"));
        assert!(!p.path_visible(&vp("Private/diary.md")));
        assert!(!p.path_visible(&vp("Private")));
        // string prefix is not containment
        assert!(p.path_visible(&vp("Private-notes/a.md")));
        assert!(p.path_visible(&vp("Work/Private/a.md")));
        assert!(p.check_path(&vp("Private/x.md")).is_err());
    }

    #[test]
    fn exclude_matches_case_and_normalisation_variants() {
        let mut p = Policy::default();
        p.exclude.push(vp("Journal/Caf\u{e9}"));
        assert!(!p.path_visible(&vp("journal/CAF\u{c9}/x.md")));
        assert!(!p.path_visible(&vp("Journal/Cafe\u{301}/x.md"))); // NFD
    }

    #[test]
    fn include_limits_and_exclude_wins() {
        let mut p = Policy::default();
        p.include.push(vp("Projects"));
        p.exclude.push(vp("Projects/Secret"));
        assert!(p.path_visible(&vp("Projects/a.md")));
        assert!(p.path_visible(&vp("projects/a.md")));
        assert!(!p.path_visible(&vp("Projects/Secret/b.md")));
        assert!(!p.path_visible(&vp("Inbox/c.md")));
        assert!(!p.path_visible(&vp("Projects-old/c.md")));
    }

    #[test]
    fn include_does_not_match_lookalikes() {
        let mut p = Policy::default();
        p.include.push(vp("Cafe"));
        assert!(!p.path_visible(&vp("Caf\u{e9}/x.md")));
        p.include = vec![vp("Caf\u{e9}")];
        assert!(p.path_visible(&vp("Cafe\u{301}/x.md"))); // NFD of the same name
    }

    #[test]
    fn dir_listable_reaches_included_folders() {
        let mut p = Policy::default();
        p.include.push(vp("Work/Projects"));
        p.exclude.push(vp("Work/Projects/Old"));
        assert!(p.dir_listable(&VaultPath::root()));
        assert!(p.dir_listable(&vp("Work")));
        assert!(!p.path_visible(&vp("Work/todo.md")));
        assert!(p.dir_listable(&vp("Work/Projects/New")));
        assert!(!p.dir_listable(&vp("Work/Projects/Old")));
        assert!(!p.dir_listable(&vp("Home")));
    }

    #[test]
    fn rate_limit_sliding_window() {
        let mut rl = RateLimiter::new();
        let lim = RateLimit { max: 3, window_ms: 1000 };
        for t in [0, 10, 20] {
            rl.check_and_record("s1", RateClass::Read, lim, t).unwrap();
        }
        let err = rl.check_and_record("s1", RateClass::Read, lim, 500).unwrap_err();
        assert_eq!(err, Refusal::RateLimited { class: RateClass::Read, retry_after_ms: 500 });
        assert!(err.to_string().contains("reads"));
        // other session and other class have their own budgets
        rl.check_and_record("s2", RateClass::Read, lim, 500).unwrap();
        rl.check_and_record("s1", RateClass::Proposal, lim, 500).unwrap();
        // the first event leaves the window at t=1000
        rl.check_and_record("s1", RateClass::Read, lim, 1000).unwrap();
        assert!(rl.check_and_record("s1", RateClass::Read, lim, 1005).is_err());
    }

    #[test]
    fn refused_calls_do_not_consume_budget() {
        let mut rl = RateLimiter::new();
        let lim = RateLimit { max: 1, window_ms: 100 };
        rl.check_and_record("s", RateClass::Proposal, lim, 0).unwrap();
        for t in 1..50 {
            assert!(rl.check_and_record("s", RateClass::Proposal, lim, t).is_err());
        }
        rl.check_and_record("s", RateClass::Proposal, lim, 100).unwrap();
    }

    #[test]
    fn unlimited_and_unclassified_pass() {
        let mut rl = RateLimiter::new();
        for t in 0..1000 {
            rl.check_and_record("s", RateClass::Read, RateLimit::UNLIMITED, t).unwrap();
            rl.check_and_record("s", RateClass::None, RateLimit { max: 1, window_ms: 10 }, t).unwrap();
        }
    }

    #[test]
    fn end_session_resets_budget() {
        let mut rl = RateLimiter::new();
        let lim = RateLimit { max: 1, window_ms: 1_000_000 };
        rl.check_and_record("s", RateClass::Read, lim, 0).unwrap();
        assert!(rl.check_and_record("s", RateClass::Read, lim, 1).is_err());
        rl.end_session("s");
        rl.check_and_record("s", RateClass::Read, lim, 2).unwrap();
    }

    #[test]
    fn policy_limits_by_class() {
        let p = Policy::default();
        assert_eq!(p.limit_for(RateClass::Read), p.read_limit);
        assert_eq!(p.limit_for(RateClass::Proposal), p.proposal_limit);
        assert_eq!(tool_spec("note_read").unwrap().rate, RateClass::Read);
        assert_eq!(tool_spec("note_propose_edit").unwrap().rate, RateClass::Proposal);
        assert_eq!(tool_spec("note_edit").unwrap().rate, RateClass::Proposal);
        assert_eq!(tool_spec("ui_show").unwrap().rate, RateClass::None);
    }
}
