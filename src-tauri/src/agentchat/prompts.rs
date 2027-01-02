// SPDX-License-Identifier: GPL-3.0-or-later
/*! #723: saved prompts. A message that starts with "/<name>" is sent as the text of the note
agent/prompts/<name>.md, followed by whatever the user typed after the name.

What the user typed never becomes a path: the name is looked up among the notes the index knows
directly in that folder, and the note found there is read through vaultfs (no symlink followed at
any component, size capped). A "/word" with no such note is an ordinary message ("/etc/hosts is
wrong" stays as typed). The text is expanded once: a prompt cannot call another one. It is only a
user message: it grants nothing, the tool policy, the mode and the permission cards hold as always.
*/
use super::{cmds, md};
use crate::{vaultfs, Vault};
use serde_json::{json, Value};
use std::path::Path;

pub const DIR: &str = "agent/prompts";
/// a prompt note larger than this is refused, not cut
pub const PROMPT_MAX: u64 = 64 << 10;
const NAME_MAX: usize = 64;
/// notes offered (and read for their first line) at most
const LIST_MAX: usize = 200;

/// a note name that can be typed after "/": one word, no separator, not hidden
fn callable(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= NAME_MAX
        && !name.starts_with('.')
        && !name.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | ':'))
}

/// the prompt names among the index's note names ("folder/name", no extension), sorted
pub fn names(index: &[String]) -> Vec<String> {
    let mut v: Vec<String> = index.iter().filter_map(|n| n.strip_prefix(DIR)?.strip_prefix('/')).filter(|n| callable(n)).map(str::to_string).collect();
    v.sort();
    v
}

/// the note's text without its frontmatter
fn body(note: &str) -> &str {
    opensidian_lib::bases::query::split_frontmatter(note).1.trim()
}

/// the message to send for what the user typed: None = send it as typed. `read` gets a
/// vault-relative path built from an indexed name, never from the typed text.
pub fn expand(typed: &str, index: &[String], read: &dyn Fn(&str) -> Result<String, String>) -> Result<Option<String>, String> {
    let Some(rest) = typed.trim().strip_prefix('/') else { return Ok(None) };
    let (word, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let all = names(index);
    // the exact name first, then ignoring case ("/Summarize")
    let low = word.to_lowercase();
    let Some(name) = all.iter().find(|n| *n == word).or_else(|| all.iter().find(|n| n.to_lowercase() == low)) else { return Ok(None) };
    let rel = format!("{DIR}/{name}.md");
    let note = read(&rel).map_err(|e| format!("agent: the prompt {rel} cannot be read ({e})"))?;
    let text = body(&note);
    if text.is_empty() {
        return Err(format!("agent: the prompt {rel} is empty"));
    }
    let args = args.trim();
    Ok(Some(if args.is_empty() { text.to_string() } else { format!("{text}\n\n{args}") }))
}

pub(crate) fn read(root: &Path, rel: &str) -> Result<String, String> {
    let b = vaultfs::read(root, Path::new(rel), PROMPT_MAX).map_err(|e| e.to_string())?;
    String::from_utf8(b).map_err(|_| "not UTF-8 text".to_string())
}

/* The saved prompts for the "/" list: [{name, hint}], hint = the note's first line.
   gate: core plugin on; no argument from the page; reads only the notes directly in
   agent/prompts of the window's own vault (index names, vaultfs read). */
#[tauri::command]
pub(crate) fn agentchat_prompts(v: tauri::State<'_, Vault>) -> Result<Vec<Value>, String> {
    let (p, _) = cmds::window_vault(&v)?;
    cmds::require_on(&p)?;
    Ok(crate::span_timed!("agentchat_prompts", {
        let index = v.index.lock().unwrap_or_else(|e| e.into_inner()).names().to_vec();
        names(&index)
            .into_iter()
            .take(LIST_MAX)
            .map(|n| {
                let hint = read(&p, &format!("{DIR}/{n}.md")).map(|t| md::title_of(body(&t))).unwrap_or_default();
                json!({"name": n, "hint": hint})
            })
            .collect()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn index(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// expand over a fake vault that records every path asked for
    fn run(typed: &str, ix: &[&str], note: &str) -> (Result<Option<String>, String>, Vec<String>) {
        let asked = RefCell::new(vec![]);
        let r = expand(typed, &index(ix), &|p| {
            asked.borrow_mut().push(p.to_string());
            Ok(note.to_string())
        });
        (r, asked.into_inner())
    }

    #[test]
    fn a_slash_name_becomes_the_notes_text_plus_the_rest() {
        let ix = ["agent/prompts/summarize", "Plan"];
        let (r, asked) = run("/summarize", &ix, "Summarize the note.\n");
        assert_eq!((r.unwrap().as_deref(), asked), (Some("Summarize the note."), vec!["agent/prompts/summarize.md".to_string()]));
        assert_eq!(run("/summarize [[Plan.md]]", &ix, "Do it.").0.unwrap().unwrap(), "Do it.\n\n[[Plan.md]]");
        assert_eq!(run("/summarize\nline two", &ix, "Do it.").0.unwrap().unwrap(), "Do it.\n\nline two");
        assert_eq!(run("/Summarize", &ix, "Do it.").0.unwrap().unwrap(), "Do it.");
        assert_eq!(run("/summarize", &ix, "---\ntags: [x]\n---\n\nDo it.\n").0.unwrap().unwrap(), "Do it.", "no frontmatter in the message");
        assert_eq!(run("/summarize", &ix, "/summarize again").0.unwrap().unwrap(), "/summarize again", "expanded once");
        assert!(run("/summarize", &ix, "---\na: 1\n---\n\n").0.unwrap_err().contains("agent/prompts/summarize.md is empty"));
        assert!(expand("/summarize", &index(&ix), &|_| Err("too large".into())).unwrap_err().contains("too large"));
    }

    #[test]
    fn anything_else_is_sent_as_typed_and_reads_nothing() {
        let ix = ["agent/prompts/summarize", "agent/secret", "secret", "agent/prompts/sub/deep", "agent/prompts/.hidden", "agent/prompts/two words", "agent/promptsX/y"];
        for t in ["hello", "see /summarize", "/", "/nope", "/etc/hosts is wrong", "/../secret", "/../../secret", "/..", "/./summarize", "/sub/deep", "/deep", "/.hidden", "/two", "/two words",
            "/prompts/summarize", "/agent/prompts/summarize", "/summarize.md", "/summarize/../../secret", "/..\\secret", "//summarize", "/C:secret", "/y", "/%2e%2e/secret"] {
            assert_eq!(run(t, &ix, "x"), (Ok(None), vec![]), "{t:?}");
        }
    }

    #[test]
    fn only_notes_directly_in_the_folder_are_offered() {
        let ix = index(&["agent/prompts/b", "agent/prompts/a", "agent/x", "a", "agent/prompts/sub/c", "agent/prompts/two words", "agent/prompts/.h", "other/agent/prompts/z", "agent/prompts2/q"]);
        assert_eq!(names(&ix), ["a", "b"]);
        assert_eq!(names(&index(&[&format!("agent/prompts/{}", "n".repeat(65))])), Vec::<String>::new());
    }

    #[cfg(unix)]
    #[test]
    fn the_read_refuses_a_symlink_and_a_large_file() {
        let d = std::env::temp_dir().join(format!("agcprompts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("v/agent/prompts")).unwrap();
        std::fs::write(d.join("outside.md"), "SECRET").unwrap();
        std::os::unix::fs::symlink(d.join("outside.md"), d.join("v/agent/prompts/link.md")).unwrap();
        std::fs::write(d.join("v/agent/prompts/big.md"), vec![b'x'; PROMPT_MAX as usize + 1]).unwrap();
        std::fs::write(d.join("v/agent/prompts/ok.md"), "fine").unwrap();
        let v = d.join("v");
        assert_eq!(read(&v, "agent/prompts/ok.md").unwrap(), "fine");
        assert!(read(&v, "agent/prompts/link.md").is_err(), "a symlink out of the vault");
        assert!(read(&v, "agent/prompts/big.md").is_err(), "over PROMPT_MAX");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// AGENTS.md: the command states its gate, checks the plugin switch, takes nothing from the
    /// page and is registered; the send expands before the message is stored
    #[test]
    fn the_command_and_the_send_keep_their_guards() {
        let all = include_str!("prompts.rs");
        let src = &all[..all.find("#[cfg(test)]").unwrap()];
        assert_eq!(src.matches("#[tauri::command]").count(), 1);
        assert!(src.contains("gate: core plugin on;") && src.contains("cmds::require_on(&p)?;"));
        assert!(src.contains("fn agentchat_prompts(v: tauri::State<'_, Vault>) ->"), "no argument from the page");
        assert!(include_str!("../main.rs").contains("agentchat::prompts::agentchat_prompts"));
        let sess = include_str!("sess.rs");
        let send = &sess[sess.find("fn agentchat_send(").unwrap()..];
        assert!(send.find("prompts::expand(").unwrap() < send.find("writer.user(&text)").unwrap());
    }
}
