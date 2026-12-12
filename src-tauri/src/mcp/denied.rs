// SPDX-License-Identifier: GPL-3.0-or-later
/* Agent access, refused calls: a call the vault's settings refused may be put to the user in
   the native denied-call dialog (consent::agent_denied_question): Deny (default), Deny for
   this session, Always deny, Allow once, Allow always. An agent can make refusals at will (a
   note it reads can tell it to), so asking is rationed here, in Rust, before anything is
   shown: one open dialog per vault (a refusal meanwhile is refused at once, never queued),
   one question per (session, tool, target), a cooldown per session after Deny or a timeout,
   a cap per minute across sessions, a quiet session after "Deny for this session", and the
   vault's "Always deny" list. Every refusal is counted per session, asked or not, so the
   suppressed ones stay visible in the app. Nothing here writes: the caller persists
   Outcome::persist through cfgstore's one writer. */
use super::cfg::{self, Access, Change, SAFE_COMMANDS};
use crate::consent;
use opensidian_mcp_core::paths::VaultPath;
use opensidian_mcp_core::policy::{Grant, Refusal};
use opensidian_mcp_core::protocol::{Decision, DeniedCall};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Mutex;

/// no new question for a session this long after it was denied (or timed out)
pub const COOLDOWN_MS: u64 = 60_000;
/// at most this many questions per minute, all sessions together
pub const PER_MINUTE: usize = 4;
const MINUTE_MS: u64 = 60_000;
/// the client's self-reported name is shown cut to this many characters
pub const CLIENT_MAX: usize = 64;
/// a target longer than this is never asked about (it could not be read in the dialog)
pub const TARGET_MAX: usize = 512;
/// the dialog answers Deny by itself after this long (the agent's call waits meanwhile)
pub const ASK_TIMEOUT_MS: u64 = 60_000;

/// the buttons of the denied-call dialog
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Deny,
    /// Deny, and ask nothing more for this session
    DenySession,
    /// Deny, and never ask about this key again in this vault (stored)
    AlwaysDeny,
    AllowOnce,
    AllowAlways,
}

/// what came back from the dialog
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Answer(Answer),
    /// nobody answered within ASK_TIMEOUT_MS: Deny
    Timeout,
    /// the dialog could not be shown (another native question is up, no window): Deny
    NotShown,
}

/// one session's refusals: every one, the ones asked about, the ones refused silently
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub refused: u64,
    pub asked: u64,
    pub suppressed: u64,
}

/// what to answer the agent and what to write (empty = nothing)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub decision: Decision,
    pub persist: Vec<Change>,
}

impl Outcome {
    fn deny() -> Outcome {
        Outcome { decision: Decision::Deny, persist: Vec::new() }
    }
}

/// the rationing state (one per runtime, mcp::server; time comes from the caller)
#[derive(Debug, Default)]
pub struct Gate {
    /// vault ids with a denied-call dialog up
    open: BTreeSet<String>,
    /// (session, tool, target) already asked about
    asked: BTreeSet<(String, String, String)>,
    /// session -> no question before this time
    cooldown: BTreeMap<String, u64>,
    /// sessions answered "Deny for this session"
    quiet: BTreeSet<String>,
    /// when the recent questions were asked (all sessions)
    recent: VecDeque<u64>,
    /// (vault, key) answered "Always deny" in this run (the stored list covers later runs)
    always: BTreeSet<(String, String)>,
    counts: BTreeMap<String, Counts>,
}

impl Gate {
    pub const fn new() -> Gate {
        Gate {
            open: BTreeSet::new(),
            asked: BTreeSet::new(),
            cooldown: BTreeMap::new(),
            quiet: BTreeSet::new(),
            recent: VecDeque::new(),
            always: BTreeSet::new(),
            counts: BTreeMap::new(),
        }
    }

    pub fn counts(&self, session: &str) -> Counts {
        self.counts.get(session).copied().unwrap_or_default()
    }

    /// the connection closed: its quiet / cooldown / coalescing and counts go with it
    pub fn end_session(&mut self, session: &str) {
        self.asked.retain(|(s, _, _)| s != session);
        self.cooldown.remove(session);
        self.quiet.remove(session);
        self.counts.remove(session);
    }

    fn count(&mut self, session: &str) -> &mut Counts {
        self.counts.entry(session.to_string()).or_default()
    }
}

fn lock(g: &Mutex<Gate>) -> std::sync::MutexGuard<'_, Gate> {
    g.lock().unwrap_or_else(|e| e.into_inner())
}

/// the setting that blocked the call, in our words (no agent string in it)
fn why(r: &Refusal) -> String {
    match r {
        Refusal::NeedsMode { needs, current, .. } => {
            format!("this tool needs {} mode; this vault is in {} mode", needs.label(), current.label())
        }
        Refusal::ToolDisabled(_) => "this tool is switched off for this vault".into(),
        Refusal::NoCommandsAllowed => "no commands are on this vault's allowlist".into(),
        Refusal::CommandNotAllowed(_) => "this command is not on this vault's allowlist".into(),
        Refusal::PathExcluded(_) => "this path is in a folder this vault does not share with agents".into(),
        Refusal::UnknownTool(_) | Refusal::RateLimited { .. } => "refused".into(),
    }
}

/// the stored config change "Allow always" writes for `grants`: the smallest one, built
/// from the stored lists. None = it cannot be offered (an unreviewed command, a path that
/// does not parse, a list that would be too long).
fn changes_for(a: &Access, vault_id: &str, grants: &[Grant]) -> Option<Vec<Change>> {
    let va = a.vault(vault_id);
    let vault = || vault_id.to_string();
    let mut out = Vec::new();
    let (mut include, mut exclude) = (va.include.clone(), va.exclude.clone());
    let mut folders = false;
    for g in grants {
        match g {
            Grant::Mode(m) => out.push(Change::Mode { vault: vault(), mode: m.as_str().into() }),
            Grant::ToolOn(t) => out.push(Change::Tool { vault: vault(), tool: t.clone(), on: true }),
            Grant::Command(id) => {
                if !SAFE_COMMANDS.contains(&id.as_str()) {
                    return None;
                }
                let mut ids = va.commands.clone();
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
                out.push(Change::Commands { vault: vault(), ids });
            }
            Grant::Unexclude(p) => {
                exclude.retain(|e| VaultPath::parse(e).ok().as_ref() != Some(p));
                folders = true;
            }
            Grant::Include(p) => {
                let s = p.as_string();
                if !include.contains(&s) {
                    include.push(s);
                }
                folders = true;
            }
        }
    }
    if folders {
        out.push(Change::Folders { vault: vault(), include, exclude });
    }
    // what the one writer would accept, exactly (a too-long list is never offered)
    out.into_iter().map(|c| cfg::validate(c).ok()).collect()
}

/// a call the policy refused, put to the user if the gate lets it: `ask` shows the native
/// dialog and BLOCKS until the answer (the gate's lock is not held meanwhile). `a` = the
/// stored state (Always deny list, the lists Allow always extends), `vault_path` = the
/// vault's path as Rust holds it.
pub fn decide(
    gate: &Mutex<Gate>,
    a: &Access,
    vault_id: &str,
    vault_path: &str,
    c: &DeniedCall,
    now: u64,
    ask: impl FnOnce(consent::Question) -> Reply,
) -> Outcome {
    let target = c.target.clone().unwrap_or_default();
    let coalesce = (c.session.clone(), c.tool.clone(), target.clone());
    let persist_always = changes_for(a, vault_id, &c.grants);
    {
        let mut g = lock(gate);
        g.count(&c.session).refused += 1;
        let stored_deny = a.vault(vault_id).ask_deny.contains(&c.key);
        let silent = !c.refusal.asks()
            || c.grants.is_empty()
            || persist_always.is_none()
            || target.chars().count() > TARGET_MAX
            || stored_deny
            || g.always.contains(&(vault_id.to_string(), c.key.clone()))
            || g.quiet.contains(&c.session)
            || g.asked.contains(&coalesce)
            || g.cooldown.get(&c.session).is_some_and(|&t| now < t)
            || g.open.contains(vault_id);
        while g.recent.front().is_some_and(|&t| now.saturating_sub(t) >= MINUTE_MS) {
            g.recent.pop_front();
        }
        if silent || g.recent.len() >= PER_MINUTE {
            g.count(&c.session).suppressed += 1;
            return Outcome::deny();
        }
        g.open.insert(vault_id.to_string());
        g.recent.push_back(now);
        g.count(&c.session).asked += 1;
    }
    let persist_always = persist_always.unwrap_or_default();
    // what Allow always would change, as before -> after
    let mut cur = a.clone();
    let mut lines = Vec::new();
    for ch in &persist_always {
        let next = cfg::step(&cur, ch);
        lines.extend(cfg::describe(&cur, &next, vault_id));
        cur = next;
    }
    let client: String = {
        let mut s: String = c.client.chars().take(CLIENT_MAX).collect();
        if c.client.chars().count() > CLIENT_MAX {
            s.push('…');
        }
        s
    };
    let q = consent::agent_denied_question(vault_path, &client, &c.tool, c.target.as_deref(), &why(&c.refusal), &lines);
    let asked_at = std::time::Instant::now();
    let reply = ask(q);
    // the cooldown runs from the answer, not from the call: a slow Deny still gets all of it
    let answered = now.saturating_add(u64::try_from(asked_at.elapsed().as_millis()).unwrap_or(u64::MAX));
    let mut g = lock(gate);
    g.open.remove(vault_id);
    if reply != Reply::NotShown {
        g.asked.insert(coalesce);
    }
    match reply {
        Reply::NotShown => Outcome::deny(),
        Reply::Timeout | Reply::Answer(Answer::Deny) => {
            g.cooldown.insert(c.session.clone(), answered.saturating_add(COOLDOWN_MS));
            Outcome::deny()
        }
        Reply::Answer(Answer::DenySession) => {
            g.quiet.insert(c.session.clone());
            Outcome::deny()
        }
        Reply::Answer(Answer::AlwaysDeny) => {
            g.always.insert((vault_id.to_string(), c.key.clone()));
            let mut keys = a.vault(vault_id).ask_deny;
            if !keys.contains(&c.key) {
                keys.push(c.key.clone());
            }
            match cfg::validate(Change::AskDeny { vault: vault_id.to_string(), keys }) {
                Ok(ch) => Outcome { decision: Decision::Deny, persist: vec![ch] },
                // the list is full: this run still never asks about it again
                Err(_) => Outcome::deny(),
            }
        }
        Reply::Answer(Answer::AllowOnce) => Outcome { decision: Decision::AllowOnce, persist: Vec::new() },
        Reply::Answer(Answer::AllowAlways) => Outcome { decision: Decision::AllowAlways, persist: persist_always },
    }
}
