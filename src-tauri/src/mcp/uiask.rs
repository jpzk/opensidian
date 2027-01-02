// SPDX-License-Identifier: GPL-3.0-or-later
/* #718: a question from an agent tool to the page, and the page's one answer.

   workspace_state is what the user sees, and only the page knows it. The tool thread
   emits a typed `agent:intent` event carrying a fresh random id, then waits (bounded) for
   the page to call `agent_ui_answer` with that id (ui/agentui.js). Asked on demand: the
   page reports nothing while no agent looks, and an answer is never stale.

   The page is not trusted with the shape: `clean_state` rebuilds the payload from known
   fields, drops every entry whose path is not a plain vault path (mcp-core hides excluded
   paths by parsing them, so one it cannot parse must never get that far), and caps sizes. */
use opensidian_mcp_core::host::UiOutcome;
use opensidian_mcp_core::paths::VaultPath;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Mutex;
use std::time::Duration;

/// how long a tool waits for the page to say what is open
pub const STATE_WAIT: Duration = Duration::from_secs(3);
/// how long ui_show waits: the page holds it up to 4 s while the user types, then opens it
pub const SHOW_WAIT: Duration = Duration::from_secs(12);

const MAX_ANSWER: usize = 256 * 1024;
const MAX_TABS: usize = 200;
const MAX_TEXT: usize = 8000;
const MAX_IDS: usize = 200;

/// questions waiting for the page: id -> the waiting tool thread. One table per process:
/// a process holds one vault and one page.
static ASKS: Mutex<BTreeMap<String, SyncSender<Value>>> = Mutex::new(BTreeMap::new());

fn asks() -> std::sync::MutexGuard<'static, BTreeMap<String, SyncSender<Value>>> {
    ASKS.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, PartialEq, Eq)]
pub enum NoAnswer {
    /// no window to ask
    NoWindow,
    /// the page did not answer in time
    Late,
}

/// Emit `ev` with a fresh `ask` id and wait for the page's answer. Never call it on the
/// main thread: the answer arrives through it.
pub fn ask(emit: impl FnOnce(&Value) -> bool, mut ev: Value, wait: Duration) -> Result<Value, NoAnswer> {
    let mut b = [0u8; 16];
    crate::vaultfs::os_random(&mut b).map_err(|_| NoAnswer::NoWindow)?;
    let id: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let (tx, rx) = sync_channel(1);
    ev["ask"] = json!(id);
    asks().insert(id.clone(), tx);
    let got = if emit(&ev) { rx.recv_timeout(wait).map_err(|_| NoAnswer::Late) } else { Err(NoAnswer::NoWindow) };
    asks().remove(&id);
    got
}

/// hand the page's answer to the tool waiting on `id`; false = nobody waits (any more)
pub fn answer(id: &str, value: Value) -> bool {
    let Some(tx) = asks().remove(id) else { return false };
    tx.try_send(value).is_ok()
}

/* #718: the page's answer to one question of an agent tool.
   gate: trust. It only completes a question Rust itself asked, named by a one-time 128-bit id;
   it opens, writes and grants nothing. The value is size-capped here and rebuilt field by field
   (clean_state), and the agent's folder policy is applied to it afterwards in mcp-core. */
#[tauri::command]
pub fn agent_ui_answer(id: String, value: Value) -> bool {
    if id.len() != 32 || value.to_string().len() > MAX_ANSWER {
        return false;
    }
    answer(&id, value)
}

fn cut(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// a view type or mode name: short, plain characters
fn word(v: &Value) -> Option<String> {
    let s = v.as_str()?;
    let ok = !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'));
    ok.then(|| s.to_string())
}

/// `{view, path?, ...}`; None = not an object, or a path that is not a plain vault path
fn entry(v: &Value) -> Option<Map<String, Value>> {
    v.as_object()?;
    let mut o = Map::new();
    match &v["path"] {
        Value::Null => {}
        p => {
            o.insert("path".into(), json!(VaultPath::parse(p.as_str()?).ok()?.as_string()));
        }
    }
    o.insert("view".into(), json!(word(&v["view"]).unwrap_or_else(|| "other".into())));
    if let Some(m) = word(&v["mode"]) {
        o.insert("mode".into(), json!(m));
    }
    for k in ["visible", "unsaved"] {
        if let Some(b) = v[k].as_bool() {
            o.insert(k.into(), json!(b));
        }
    }
    Some(o)
}

/// the workspace_state payload, rebuilt from the page's answer
pub fn clean_state(v: &Value) -> Value {
    let tabs: Vec<Value> = v["tabs"].as_array().into_iter().flatten().take(MAX_TABS).filter_map(entry).map(Value::Object).collect();
    let active = entry(&v["active"]).map(|mut a| {
        // the canvas viewport and selection live INSIDE active, so hiding an excluded file hides them too
        let vp = &v["active"]["viewport"];
        if let (Some(x), Some(y), Some(w), Some(h), Some(z)) = (vp["x"].as_f64(), vp["y"].as_f64(), vp["w"].as_f64(), vp["h"].as_f64(), vp["zoom"].as_f64()) {
            a.insert("viewport".into(), json!({"x": x.round(), "y": y.round(), "w": w.round(), "h": h.round(), "zoom": z}));
        }
        // #781: the comment the user is at, for the same reason in here
        if let Some(id) = v["active"]["comment_id"].as_str().filter(|s| opensidian_lib::comments::id::is_id(s)) {
            a.insert("comment_id".into(), json!(id));
        }
        if let Some(ids) = v["active"]["selected_ids"].as_array() {
            let ids: Vec<String> = ids.iter().filter_map(Value::as_str).take(MAX_IDS).map(|s| cut(s, 200)).collect();
            a.insert("selected_ids".into(), json!(ids));
        }
        a
    });
    let sel = &v["selection"];
    // a selection belongs to the active file and names it, so the folder policy can hide it
    let same = active.as_ref().and_then(|a| a.get("path")).is_some_and(|p| Some(p) == sel.get("path"));
    let selection = match (same, sel["from"].as_u64(), sel["to"].as_u64(), sel["text"].as_str()) {
        (true, Some(from), Some(to), Some(text)) if from < to => json!({
            "path": sel["path"], "from": from, "to": to,
            "line_from": sel["line_from"].as_u64(), "line_to": sel["line_to"].as_u64(),
            "text": cut(text, MAX_TEXT),
            "truncated": sel["truncated"].as_bool().unwrap_or(false) || text.chars().count() > MAX_TEXT,
            "before": cut(sel["before"].as_str().unwrap_or(""), 200),
            "after": cut(sel["after"].as_str().unwrap_or(""), 200),
        }),
        _ => Value::Null,
    };
    json!({"active": active, "tabs": tabs, "selection": selection})
}

/// what workspace_state says when the page could not be asked: never "nothing is open"
pub fn no_state(why: NoAnswer) -> Value {
    let why = match why {
        NoAnswer::NoWindow => "no opensidian window is showing this vault",
        NoAnswer::Late => "the opensidian window did not answer in time",
    };
    json!({"active": null, "tabs": [], "unavailable": format!("{why}; what is open is unknown")})
}

/// ui_show's result: shown only if the page says so
pub fn outcome(got: Result<Value, NoAnswer>) -> UiOutcome {
    let why = match got {
        Ok(v) if v["shown"] == json!(true) => return UiOutcome { shown: true, deferred_reason: None },
        Ok(v) => v["reason"].as_str().map(|r| cut(r, 200)).unwrap_or_else(|| "the opensidian window could not show it".into()),
        Err(NoAnswer::NoWindow) => "no opensidian window is showing this vault".into(),
        Err(NoAnswer::Late) => "the opensidian window did not confirm it in time".into(),
    };
    UiOutcome { shown: false, deferred_reason: Some(why) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// a page that answers each question with `v` from another thread
    fn page(v: Value) -> impl FnOnce(&Value) -> bool {
        move |ev: &Value| {
            let id = ev["ask"].as_str().unwrap().to_string();
            std::thread::spawn(move || assert!(agent_ui_answer(id, v)));
            true
        }
    }

    #[test]
    fn uiask_returns_the_answer_of_its_own_question_once() {
        let got = ask(page(json!({"n": 1})), json!({"kind": "state"}), Duration::from_secs(5));
        assert_eq!(got, Ok(json!({"n": 1})));
        let mut id = String::new();
        let r = ask(|ev| { id = ev["ask"].as_str().unwrap().into(); true }, json!({}), Duration::from_millis(20));
        assert_eq!(r, Err(NoAnswer::Late));
        assert_eq!(id.len(), 32);
        assert!(!agent_ui_answer(id, json!({})), "a late answer finds nobody");
        assert!(!agent_ui_answer("0".repeat(32), json!({})), "an unknown id");
        assert_eq!(ask(|_| false, json!({}), Duration::from_secs(5)), Err(NoAnswer::NoWindow));
    }

    #[test]
    fn uiask_refuses_an_oversized_answer() {
        let mut said = true;
        let r = ask(
            |ev| {
                said = agent_ui_answer(ev["ask"].as_str().unwrap().into(), json!("x".repeat(MAX_ANSWER)));
                true
            },
            json!({}),
            Duration::from_millis(20),
        );
        assert!(!said);
        assert_eq!(r, Err(NoAnswer::Late));
    }

    #[test]
    fn clean_state_keeps_known_fields_and_drops_bad_paths() {
        let s = clean_state(&json!({
            "active": {"view": "note", "path": "a/B.md", "mode": "source", "unsaved": true, "title": "leak"},
            "tabs": [
                {"view": "note", "path": "a/B.md", "visible": true},
                {"view": "note", "path": "../x.md"},
                {"view": "note", "path": 5},
                {"view": "graph"},
                {"view": "<b>"},
                "text"
            ],
            "selection": {"path": "a/B.md", "from": 1, "to": 3, "text": "bc", "line_from": 1, "line_to": 1, "before": "a", "after": "d"},
            "extra": "leak"
        }));
        assert_eq!(s["active"], json!({"view": "note", "path": "a/B.md", "mode": "source", "unsaved": true}));
        assert_eq!(s["tabs"], json!([{"view": "note", "path": "a/B.md", "visible": true}, {"view": "graph"}, {"view": "other"}]));
        assert_eq!(s["selection"]["text"], "bc");
        assert_eq!(s["selection"]["truncated"], false);
        assert!(!s.to_string().contains("leak"), "{s}");
    }

    #[test]
    fn clean_state_refuses_a_selection_that_is_not_the_active_files() {
        let sel = |path: Value| json!({"path": path, "from": 0, "to": 1, "text": "x"});
        for s in [sel(json!("Private/D.md")), sel(Value::Null)] {
            assert!(clean_state(&json!({"active": {"view": "note", "path": "A.md"}, "selection": s}))["selection"].is_null());
        }
        assert!(clean_state(&json!({"active": {"view": "graph"}, "selection": sel(Value::Null)}))["selection"].is_null());
        assert_eq!(clean_state(&json!(null)), json!({"active": null, "tabs": [], "selection": null}));
    }

    #[test]
    fn a_show_counts_only_when_the_page_confirms_it() {
        assert_eq!(outcome(Ok(json!({"shown": true}))), UiOutcome { shown: true, deferred_reason: None });
        for (got, want) in [
            (Ok(json!({"shown": false, "reason": "the user is typing"})), "typing"),
            (Ok(json!({"shown": "true"})), "could not show"),
            (Ok(Value::Null), "could not show"),
            (Err(NoAnswer::NoWindow), "no opensidian window"),
            (Err(NoAnswer::Late), "in time"),
        ] {
            let o = outcome(got);
            assert!(!o.shown && o.deferred_reason.as_deref().unwrap().contains(want), "{o:?}");
        }
    }

    #[test]
    fn agent_ui_answer_is_registered_and_the_page_listens() {
        let main = include_str!("../main.rs");
        assert!(main[main.find("generate_handler![").unwrap()..].contains("mcp::uiask::agent_ui_answer"));
        assert!(include_str!("../../../ui/index.html").contains("<script src=\"agentui.js\"></script>"));
        let js = include_str!("../../../ui/agentui.js");
        assert!(js.contains("T.event.listen(\"agent:intent\"") && js.contains("\"agent_ui_answer\""));
    }
}
