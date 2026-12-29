// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* goal tpl-ui — the Templates core plugin's backend: the Tauri commands the UI (ui/templates.js) calls around the
   tpl engine (src-tauri/src/tpl, PR #618). Independent implementation of a Templater-compatible template language;
   no Templater source code was used.

   tpl_list(folder)        -> the notes under the template folder (vault-relative paths, ".md")
   tpl_render(req)         -> done{output, cursors, ops} | need{prompt|suggest} | refused{list} | error{msg, line, limit}
   tpl_apply_ops(req)      -> one result per confirmed file operation (rename / move / create), in order
   tpl_templater_import()  -> the community Templater's settings (data.json), read ONLY when the user clicks "Import"

   Security model (threat -> mitigation, tests in this file's `tests` module):
   - a template is DATA: rendering runs the interpreter (no eval, no JS engine), with the engine's limits (steps,
     time, sizes, include depth, prompts, ops). Render runs on the async pool (`#[tauri::command(async)]`) and the
     engine itself runs on its own big-stack thread: never the UI thread.
   - vault confinement: every path (template, include, target, op) goes through safe_rel / note_rel (no "..", no
     absolute path, no hidden component such as ".obsidian") and the no-follow vaultfs reads/writes.
   - no partial output: only `done` carries text; refused / error / need carry none. The UI inserts nothing else.
   - file operations are never performed during a render: they come back as `ops` with resolved paths; the UI shows
     them in one confirmation dialog and only then calls tpl_apply_ops, which re-checks every path and never
     overwrites (create = O_EXCL, move = claim + renameat via move_note_in).
   - triggers (auto-render on note creation) are not a backend feature: the UI fires them only for notes THIS app
     created through a user action, and only when the user turned the trigger on (stored outside the vault). */

use super::{cur_vault, create_note_in, link_consent_in, move_note_in, note_rel, safe_rel, update_links_in, vcfg_read, templates_format, Vault, EXISTS};
use opensidian_lib::datefmt::{self, Tm};
use opensidian_lib::index::{self, Index};
use opensidian_lib::tpl::api::{self, Answer, Ctx, Host, InputReq, Limits, Op, Outcome, Target};
use opensidian_lib::vaultfs;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tauri::State;

/// the most templates the picker lists (a template folder is small; a huge one must not stall the UI)
pub const MAX_LISTED: usize = 2000;
/// the community Templater's settings file (read on an explicit click only)
pub const TEMPLATER_DATA: &str = ".obsidian/plugins/templater-obsidian/data.json";

/// read-only vault access for the engine: includes, find_tfile, exists. Notes only, vault-confined.
pub struct VaultHost {
    root: PathBuf,
    names: Vec<String>,
    cap: u64,
}

impl VaultHost {
    pub fn new(root: &Path, names: Vec<String>, lim: &Limits) -> Self {
        // 2x the engine's template size: an include over the limit still reads (bounded) and the engine reports
        // the visible size error; anything larger reads as missing
        VaultHost { root: root.to_path_buf(), names, cap: (lim.template_size as u64).saturating_mul(2) }
    }
}

impl Host for VaultHost {
    fn read(&self, path: &str) -> Option<String> {
        let name = path.strip_suffix(".md")?;
        let rel = note_rel(name)?;
        vaultfs::read_string(&self.root, &rel, self.cap).ok()
    }
    fn resolve_link(&self, link: &str, _from: &str) -> Option<String> {
        let i = index::resolve(&self.names, link)?;
        Some(format!("{}.md", self.names[i]))
    }
    fn exists(&self, path: &str) -> bool {
        let Some(rel) = safe_rel(path) else { return false };
        if let Some(n) = path.strip_suffix(".md") {
            if self.names.iter().any(|x| x == n) {
                return true;
            }
        }
        // PR #620 review: walk the parents from the vault fd (no-follow per component) so a symlinked directory
        // cannot reveal whether a file exists outside the vault
        vaultfs::Vault::open(&self.root).and_then(|v| v.p_stat(&rel)).is_ok()
    }
}

/// a vault-relative ".md" path the UI may name: "Folder/Note.md" (confined, not hidden)
pub fn md_path_ok(p: &str) -> bool {
    opensidian_lib::tpl::eval::vault_path_ok(p) && p.strip_suffix(".md").and_then(note_rel).is_some()
}

/// goal tpl-parity: templater.json (Templater data.json keys, settings.rs TEMPLATER_REL) as an object; absent /
/// unreadable / not an object = {} (every key at its default)
pub fn templater_cfg(root: &Path) -> Value {
    vcfg_read(root, crate::settings::TEMPLATER_REL)
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

/// the template folder: templater.json "templates_folder" (Templater's key), trimmed of slashes; "" = unset (the
/// picker then lists the whole vault, as Templater 2.26.0 does). Before tpl-parity it was templates.json "folder":
/// still read when templater.json has no folder, so an earlier setting keeps working.
pub fn folder_of(root: &Path) -> String {
    let c = templater_cfg(root);
    let f = match c.get("templates_folder").and_then(Value::as_str) {
        Some(s) => s.to_string(),
        None => templates_format(root, "folder").unwrap_or_default(),
    };
    f.trim().trim_matches('/').to_string()
}

/// the notes under `folder` (sorted, capped), as ".md" paths. "" = every note in the vault (Templater 2.26.0 with
/// no template folder set); a folder with no notes = an empty list (the picker opens empty, no error).
pub fn list_in(names: &[String], folder: &str) -> Result<Vec<String>, String> {
    let f = folder.trim().trim_matches('/');
    if f.is_empty() {
        let mut all: Vec<String> = names.iter().take(MAX_LISTED).map(|n| format!("{n}.md")).collect();
        all.sort();
        return Ok(all);
    }
    if safe_rel(f).is_none() {
        return Err("invalid template folder".into());
    }
    let pre = format!("{f}/");
    let mut v: Vec<String> = names.iter().filter(|n| n.starts_with(&pre)).take(MAX_LISTED).map(|n| format!("{n}.md")).collect();
    v.sort();
    Ok(v)
}

/// the template folder exists as a real folder in the vault (no-follow walk from the vault fd: a symlinked folder
/// is not one). "" = the vault root = always.
pub fn folder_exists(root: &Path, folder: &str) -> bool {
    let f = folder.trim().trim_matches('/');
    if f.is_empty() {
        return true;
    }
    let Some(rel) = safe_rel(f) else { return false };
    vaultfs::Vault::open(root).and_then(|v| v.p_stat(&rel)).is_ok_and(|s| s.kind == "folder")
}

/* the core Templates tokens, as stock's core plugin substitutes them in an inserted template: {{title}}, {{date}},
   {{time}}, {{date:FORMAT}}, {{time:FORMAT}} (moment formats, templates.json dateFormat / timeFormat as the
   defaults). Done on the template text BEFORE the Templater-syntax render, so a template using both keeps working.
   Anything else between braces is left as it is. */
pub fn core_tokens(src: &str, title: &str, tm: &Tm, date_fmt: Option<&str>, time_fmt: Option<&str>) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(a) = rest.find("{{") {
        out.push_str(&rest[..a]);
        let after = &rest[a + 2..];
        let Some(b) = after.find("}}") else {
            out.push_str(&rest[a..]);
            return out;
        };
        let inner = &after[..b];
        let rep = match inner.split_once(':') {
            _ if inner == "title" => Some(title.to_string()),
            _ if inner == "date" => Some(datefmt::render(date_fmt, datefmt::DEFAULT_DATE, tm)),
            _ if inner == "time" => Some(datefmt::render(time_fmt, datefmt::DEFAULT_TIME, tm)),
            Some(("date", f)) | Some(("time", f)) if !f.trim().is_empty() && !inner.contains('\n') => Some(datefmt::render(Some(f.trim()), datefmt::DEFAULT_DATE, tm)),
            _ => None,
        };
        match rep {
            Some(r) => out.push_str(&r),
            None => out.push_str(&rest[a..a + 2 + b + 2]),
        }
        rest = &after[b + 2..];
    }
    out.push_str(rest);
    out
}

/// the tp.file.cursor markers the engine leaves in the output ("<% tp.file.cursor(N) %>"): removed, and returned as
/// (order, UTF-16 offset in the cleaned text) so the editor can place the caret (JS strings are UTF-16)
pub fn take_cursors(s: &str) -> (String, Vec<(String, usize)>) {
    const A: &str = "<% tp.file.cursor(";
    const B: &str = ") %>";
    let mut out = String::with_capacity(s.len());
    let mut cur = Vec::new();
    let mut u16 = 0usize;
    let mut rest = s;
    while let Some(i) = rest.find(A) {
        let head = &rest[..i];
        out.push_str(head);
        u16 += head.encode_utf16().count();
        let after = &rest[i + A.len()..];
        match after.find(B) {
            Some(j) if j <= 32 && !after[..j].contains(['<', '>', '\n']) => {
                cur.push((after[..j].trim().to_string(), u16));
                rest = &after[j + B.len()..];
            }
            _ => {
                out.push_str(A);
                u16 += A.len();
                rest = after;
            }
        }
    }
    out.push_str(rest);
    // tp.file.cursor() with no order sorts first, then 1, 2, ... (numeric), as the docs' jump order
    cur.sort_by_key(|(n, _)| n.parse::<u32>().unwrap_or(0));
    (out, cur)
}

#[derive(Debug, serde::Deserialize)]
#[serde(tag = "t", content = "v")]
pub enum AnswerIn {
    /// prompt text; null = cancelled
    Text(Option<String>),
    Pick(Option<usize>),
    Picks(Option<Vec<usize>>),
}

#[derive(Debug, serde::Deserialize)]
pub struct RenderReq {
    /// the template note, ".md" path
    pub template: String,
    /// the note the output goes into, ".md" path (for "create new note" the note about to be created)
    pub target: String,
    /// the target's current text (the editor buffer; "" for a new note)
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub selection: String,
    #[serde(default)]
    pub active: Option<String>,
    pub tm: Tm,
    #[serde(default)]
    pub answers: Vec<AnswerIn>,
    /// Templater's run_mode: 0 create new from template, 1 append active file, 2 overwrite file, ...
    #[serde(default)]
    pub mode: i64,
}

fn refusals_json(rs: &[opensidian_lib::tpl::check::Refusal]) -> Value {
    Value::Array(rs.iter().map(|r| json!({"line": r.line, "construct": r.construct, "class": r.class})).collect())
}

fn err(msg: impl Into<String>, line: u32, limit: bool) -> Value {
    json!({"kind": "error", "msg": msg.into(), "line": line, "limit": limit})
}

fn parent_of(p: &str) -> &str {
    p.rfind('/').map_or("", |i| &p[..i])
}

/// frontmatter as the engine wants it (tp.frontmatter): scalars typed like YAML would (bool, number, string),
/// lists as arrays
fn frontmatter_of(content: &str) -> Value {
    let typed = |s: &str| -> Value {
        match s {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => s.parse::<i64>().map(Value::from).ok().or_else(|| s.parse::<f64>().ok().filter(|f| f.is_finite()).map(Value::from)).unwrap_or_else(|| Value::String(s.to_string())),
        }
    };
    let mut m = serde_json::Map::new();
    for (k, vs) in super::props::note_props(content) {
        let v = match vs.len() {
            0 => Value::Null,
            1 => typed(&vs[0]),
            _ => Value::Array(vs.iter().map(|s| typed(s)).collect()),
        };
        m.insert(k, v);
    }
    Value::Object(m)
}

/// the core of tpl_render, without Tauri (tests call it)
pub fn render_in(root: &Path, names: Vec<String>, tags: Vec<String>, req: &RenderReq, lim: Limits) -> Value {
    if !md_path_ok(&req.template) {
        return err(format!("invalid template path {:?}", req.template), 0, false);
    }
    if !md_path_ok(&req.target) {
        return err(format!("invalid note path {:?}", req.target), 0, false);
    }
    let host = VaultHost::new(root, names, &lim);
    let Some(tsrc) = host.read(&req.template) else {
        return err(format!("template {} not found or not readable", req.template), 0, false);
    };
    if tsrc.len() > lim.template_size {
        return err(format!("template larger than {} bytes", lim.template_size), 0, true);
    }
    let title = req.target.rsplit('/').next().unwrap_or(&req.target).trim_end_matches(".md").to_string();
    let (df, tf) = (templates_format(root, "dateFormat"), templates_format(root, "timeFormat"));
    let src = core_tokens(&tsrc, &title, &req.tm, df.as_deref(), tf.as_deref());
    let (ctime_ms, mtime_ms) = file_times(root, &req.target, req.tm.epoch_ms);
    let ctx = Ctx {
        now: req.tm,
        vault_abs: root.display().to_string(),
        template_path: req.template.clone(),
        active_path: req.active.clone().filter(|a| md_path_ok(a)),
        target: Target { path: req.target.clone(), content: req.content.clone(), ctime_ms, mtime_ms, tags, frontmatter: frontmatter_of(&req.content) },
        selection: req.selection.clone(),
        run_mode: req.mode,
        answers: req
            .answers
            .iter()
            .map(|a| match a {
                AnswerIn::Text(t) => Answer::Text(t.clone()),
                AnswerIn::Pick(p) => Answer::Pick(*p),
                AnswerIn::Picks(p) => Answer::Picks(p.clone()),
            })
            .collect(),
    };
    match api::render_with(&src, &ctx, &host, lim) {
        Outcome::Refused(rs) => json!({"kind": "refused", "template": req.template, "refusals": refusals_json(&rs)}),
        Outcome::Error { line, msg, limit } => err(msg, line, limit),
        Outcome::NeedInput(InputReq::Prompt { k, prompt, default, multiline }) => {
            json!({"kind": "need", "need": "prompt", "k": k, "prompt": prompt, "default": default, "multiline": multiline, "template": req.template})
        }
        Outcome::NeedInput(InputReq::Suggest { k, labels, placeholder, limit, multi }) => {
            json!({"kind": "need", "need": "suggest", "k": k, "labels": labels, "placeholder": placeholder, "limit": limit, "multi": multi, "template": req.template})
        }
        Outcome::Done { output, ops } => {
            let ops = match resolve_ops(&host, &ctx, &req.target, &ops, &lim) {
                Ok(o) => o,
                Err(e) => return err(e, 0, false),
            };
            let (text, cursors) = take_cursors(&output);
            json!({"kind": "done", "output": text, "cursors": cursors.iter().map(|(n, at)| json!({"n": n, "at": at})).collect::<Vec<_>>(), "ops": ops})
        }
    }
}

fn file_times(root: &Path, target: &str, now_ms: i64) -> (i64, i64) {
    let ms = |t: std::io::Result<std::time::SystemTime>| t.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64);
    match target.strip_suffix(".md").and_then(note_rel).and_then(|r| std::fs::symlink_metadata(root.join(r)).ok()) {
        Some(m) if m.is_file() => (ms(m.created()).unwrap_or(now_ms), ms(m.modified()).unwrap_or(now_ms)),
        _ => (now_ms, now_ms),
    }
}

/* the ops of a finished render, with the paths they act on, for the confirmation dialog and tpl_apply_ops:
   rename / move act on the target (its path moving along, as the engine's tp.file.path sees it); create_new names
   its file; a create_new from a template renders that template here (no prompts: a template that asks is an error,
   create_new is not recursive), so the dialog shows exactly what will be written. */
fn resolve_ops(host: &VaultHost, ctx: &Ctx, target: &str, ops: &[Op], lim: &Limits) -> Result<Vec<Value>, String> {
    let mut cur = target.to_string();
    let mut out = Vec::new();
    for op in ops {
        match op {
            Op::Rename { new_title } => {
                let to = match parent_of(&cur) {
                    "" => format!("{new_title}.md"),
                    p => format!("{p}/{new_title}.md"),
                };
                if !md_path_ok(&to) {
                    return Err(format!("file operation refused: rename to {to:?}"));
                }
                out.push(json!({"op": "rename", "from": cur, "to": to}));
                cur = to;
            }
            Op::Move { new_path } => {
                let to = format!("{}.md", new_path.strip_suffix(".md").unwrap_or(new_path.as_str()));
                if !md_path_ok(&to) {
                    return Err(format!("file operation refused: move to {to:?}"));
                }
                out.push(json!({"op": "move", "from": cur, "to": to}));
                cur = to;
            }
            Op::CreateNew { template, content, filename, folder, open } => {
                let fname = filename.clone().unwrap_or_else(|| "Untitled".into());
                // PR #620 review: "Side.md" names Side.md (strip ONE suffix; "Side.md.md" stays Side.md.md)
                let stem = fname.strip_suffix(".md").unwrap_or(&fname);
                let to = match folder.as_deref().map(|f| f.trim_matches('/')) {
                    Some(f) if !f.is_empty() => format!("{f}/{stem}.md"),
                    _ => format!("{stem}.md"),
                };
                if !md_path_ok(&to) {
                    return Err(format!("file operation refused: create {to:?}"));
                }
                let body = match (template, content) {
                    (Some(t), _) => {
                        let Some(s) = host.read(t) else { return Err(format!("create_new: template {t} not readable")) };
                        let mut c2 = ctx.clone();
                        c2.template_path = t.clone();
                        c2.target = Target { path: to.clone(), ..Default::default() };
                        c2.answers.clear();
                        match api::render_with(&s, &c2, host, *lim) {
                            Outcome::Done { output, ops } if ops.is_empty() => take_cursors(&output).0,
                            Outcome::Done { .. } => return Err("create_new: the new note's template has file operations of its own (not supported)".into()),
                            Outcome::NeedInput(_) => return Err("create_new: the new note's template asks for input (not supported)".into()),
                            Outcome::Refused(rs) => {
                                let r = rs.first().map(|r| format!("{} (line {}, {})", r.construct, r.line, r.class)).unwrap_or_default();
                                return Err(format!("create_new: template {t} refused: {r}"));
                            }
                            Outcome::Error { msg, .. } => return Err(format!("create_new: template {t}: {msg}")),
                        }
                    }
                    (None, Some(c)) => c.clone(),
                    (None, None) => String::new(),
                };
                out.push(json!({"op": "create", "to": to, "content": body, "open": open}));
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct OpIn {
    pub op: String,
    #[serde(default)]
    pub from: Option<String>,
    pub to: String,
    #[serde(default)]
    pub content: Option<String>,
}

/* apply the ops the user confirmed, in order; stops at the first failure (the rest are reported "skipped"). Each
   path is checked again here (the list comes back from the webview). rename / move: the note must still be at
   `from`, the target must not exist (move_note_in claims it O_EXCL); links are rewritten only when the vault's
   "always update links" is on (the same rule as a title rename). create: O_EXCL, never overwrites. */
pub fn apply_in(root: &Path, ix: &mut Index, ops: &[OpIn]) -> Vec<Value> {
    let mut res = Vec::new();
    let mut failed = false;
    for o in ops {
        if failed {
            res.push(json!({"op": o.op, "to": o.to, "ok": false, "msg": "skipped"}));
            continue;
        }
        let r = apply_one(root, ix, o);
        failed = r.is_err();
        res.push(match r {
            Ok(()) => json!({"op": o.op, "from": o.from, "to": o.to, "ok": true}),
            Err(e) => json!({"op": o.op, "from": o.from, "to": o.to, "ok": false, "msg": e}),
        });
    }
    res
}

fn apply_one(root: &Path, ix: &mut Index, o: &OpIn) -> Result<(), String> {
    if o.op.len() > 16 || !md_path_ok(&o.to) {
        return Err(format!("refused path {:?}", o.to));
    }
    let to = o.to.trim_end_matches(".md");
    match o.op.as_str() {
        "rename" | "move" => {
            let from = o.from.as_deref().filter(|f| md_path_ok(f)).ok_or("refused source path")?.trim_end_matches(".md");
            if from == to {
                return Ok(());
            }
            if note_rel(to).is_some_and(|r| std::fs::symlink_metadata(root.join(r)).is_ok()) {
                return Err("target exists".into());
            }
            move_note_in(root, ix, from, to)?;
            if link_consent_in(root) {
                update_links_in(root, ix, from, to);
            }
            Ok(())
        }
        "create" => match create_note_in(root, ix, to, o.content.as_deref().unwrap_or("")) {
            Err(e) if e == EXISTS => Err("target exists".into()),
            r => r,
        },
        _ => Err(format!("unknown operation {:?}", o.op)),
    }
}

/* goal tpl-parity: the community Templater's data.json, for the one-click import offer. Templater 2.26.0's keys map
   1:1 onto templater.json (settings.rs TEMPLATER_REL): templates_folder, trigger_on_file_creation_mode,
   auto_jump_to_cursor, jump_to_cursor_after_file_name, syntax_highlighting(_mobile), folder_templates,
   file_templates, enabled_templates_hotkeys, ignore_folders_on_creation. Read on an explicit user click only, never
   written here (the UI writes the confirmed keys through settings_model, which validates them again); a missing /
   unreadable / non-JSON file = None. Paths that would leave the vault or name a hidden folder are dropped, lists are
   capped. NOT imported: the trigger switch (device-only, armed only through its confirm modal), startup templates,
   user scripts and system commands (custom code: reported as counts only, so the UI can say they were skipped). */
pub fn templater_import_in(root: &Path) -> Option<Value> {
    let s = vcfg_read(root, TEMPLATER_DATA)?;
    let j: Value = serde_json::from_str(&s).ok()?;
    let j = j.as_object()?;
    let rows = crate::settings::TEMPLATER_ROWS;
    let clean = |p: &str| p.trim().trim_matches('/').to_string();
    let dir_ok = |p: &str| clean(p).is_empty() || safe_rel(&clean(p)).is_some();
    let tpl_md = |t: &str| -> Option<String> {
        let t = clean(t);
        let t = if t.ends_with(".md") { t } else { format!("{t}.md") };
        (t != ".md" && md_path_ok(&t)).then_some(t)
    };
    let mut o = serde_json::Map::new();
    if let Some(f) = j.get("templates_folder").and_then(Value::as_str).filter(|p| dir_ok(*p)) {
        o.insert("templates_folder".into(), clean(f).into());
    }
    if let Some(m) = j.get("trigger_on_file_creation_mode").and_then(Value::as_str).filter(|m| ["none", "folder", "regex"].contains(m)) {
        o.insert("trigger_on_file_creation_mode".into(), m.into());
    }
    for k in ["auto_jump_to_cursor", "jump_to_cursor_after_file_name", "syntax_highlighting", "syntax_highlighting_mobile"] {
        if let Some(b) = j.get(k).and_then(Value::as_bool) {
            o.insert(k.into(), b.into());
        }
    }
    let arr = |k: &str| j.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let mut ft = Vec::new();
    for r in arr("folder_templates").iter().take(rows) {
        let (Some(f), Some(t)) = (r.get("folder").and_then(Value::as_str), r.get("template").and_then(Value::as_str)) else { continue };
        if let (true, Some(t)) = (dir_ok(f), tpl_md(t)) {
            ft.push(json!({"folder": clean(f), "template": t}));
        }
    }
    let mut rt = Vec::new();
    for r in arr("file_templates").iter().take(rows) {
        let (Some(x), Some(t)) = (r.get("regex").and_then(Value::as_str), r.get("template").and_then(Value::as_str)) else { continue };
        if let (true, Some(t)) = (x.len() <= crate::settings::TEMPLATER_REGEX_MAX && !x.contains('\0'), tpl_md(t)) {
            rt.push(json!({"regex": x, "template": t}));
        }
    }
    let hk: Vec<Value> = arr("enabled_templates_hotkeys").iter().take(rows).filter_map(Value::as_str).filter_map(|t| tpl_md(t)).map(Value::from).collect();
    let ig: Vec<Value> = arr("ignore_folders_on_creation").iter().take(rows).filter_map(Value::as_str).filter(|p| dir_ok(*p) && !clean(*p).is_empty()).map(|p| Value::from(clean(p))).collect();
    o.insert("folder_templates".into(), ft.into());
    o.insert("file_templates".into(), rt.into());
    o.insert("enabled_templates_hotkeys".into(), hk.into());
    o.insert("ignore_folders_on_creation".into(), ig.into());
    let n = |k: &str| arr(k).len();
    let scripts = j.get("user_scripts_folder").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
    Some(json!({
        "settings": Value::Object(o),
        "skipped": {"startup": n("startup_templates"), "commands": n("templates_pairs"), "scripts": scripts}
    }))
}

/* ---------------- Tauri commands ---------------- */

fn names_of(v: &Vault) -> Vec<String> {
    v.index.lock().map(|ix| ix.names().to_vec()).unwrap_or_default()
}

#[tauri::command(async)]
pub(crate) fn tpl_list(v: State<Vault>, folder: Option<String>) -> Result<Value, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let f = folder.unwrap_or_else(|| folder_of(&root));
    // goal tpl-parity: a folder that does not exist lists nothing and says so ("missing"): Templater 2.26.0 then
    // opens the empty picker AND shows "Couldn't retrieve template files from templates folder X"
    if !folder_exists(&root, &f) {
        return Ok(json!({"folder": f, "templates": [], "missing": true}));
    }
    let list = crate::span_timed!("tpl_list", list_in(&names_of(&v), &f))?;
    Ok(json!({"folder": f, "templates": list, "missing": false}))
}

#[tauri::command(async)]
pub(crate) fn tpl_render(v: State<Vault>, req: RenderReq) -> Result<Value, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let (names, tags) = match v.index.lock() {
        Ok(ix) => {
            let key = req.target.trim_end_matches(".md");
            (ix.names().to_vec(), ix.tags(key).iter().map(|t| if t.starts_with('#') { t.clone() } else { format!("#{t}") }).collect())
        }
        Err(_) => return Err("index unavailable".into()),
    };
    Ok(crate::span_timed!("tpl_render", render_in(&root, names, tags, &req, Limits::default())))
}

#[tauri::command(async)]
pub(crate) fn tpl_apply_ops(v: State<Vault>, ops: Vec<OpIn>) -> Result<Value, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    if ops.len() > Limits::default().ops {
        return Err("too many file operations".into());
    }
    crate::span_timed!("tpl_apply_ops", {
        let mut ix = v.index.lock().map_err(|_| "index unavailable")?;
        Ok(Value::Array(apply_in(&root, &mut ix, &ops)))
    })
}

#[tauri::command(async)]
pub(crate) fn tpl_templater_import(v: State<Vault>) -> Result<Value, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    Ok(templater_import_in(&root).unwrap_or(Value::Null))
}

/* ---------------- triggers (P4, goal tpl-parity) ----------------
   ON / OFF: the app-store record "<vault id>-templates" (ls_set; ~/.opensidian.json, OUTSIDE the vault):
   {"trigger": bool}. No record / no "trigger": true = OFF. It is armed only through the UI's confirm modal ("I
   understand the risks"), as Templater 2.26.0 keeps it device-only in localStorage. A vault file can neither
   create nor change this record, so a template or a setting that arrives by sync never renders on its own. With the
   community Templater running in this vault our trigger stays off (it owns <% %> there; both would render twice).
   WHAT: templater.json (vault, Templater's data.json keys): ignore_folders_on_creation (the note is in one of them or
   below = nothing happens), trigger_on_file_creation_mode none | folder | regex, folder_templates (the deepest
   matching folder wins; "" or "/" = the whole vault), file_templates (the first regex that matches the vault-relative
   path incl. ".md" wins). Result: off | folder{template} | regex{template} | self (no template: the note is rendered
   as itself when it holds <% %>, as Templater does for a new file with content). */
const REGEX_SIZE: usize = 1 << 20;

/// goal tpl-parity: a user's file regex, compiled with bounds: pattern length <= TEMPLATER_REGEX_MAX, compiled
/// program and lazy-DFA cache <= 1 MiB, nesting <= 64. The regex crate matches in time linear in the input (no
/// backtracking), and the input is a vault path, so a hostile pattern can neither blow up memory nor stall. A
/// pattern that does not compile within the bounds (or uses JS-only syntax such as look-around) matches nothing.
pub fn bounded_regex(p: &str) -> Option<regex::Regex> {
    if p.is_empty() || p.len() > crate::settings::TEMPLATER_REGEX_MAX || p.contains('\0') {
        return None;
    }
    regex::RegexBuilder::new(p).size_limit(REGEX_SIZE).dfa_size_limit(REGEX_SIZE).nest_limit(64).build().ok()
}

fn under(dir: &str, f: &str) -> bool {
    f.is_empty() || dir == f || dir.starts_with(&format!("{f}/"))
}

pub fn trigger_for(rec: Option<&Value>, cfg: &Value, templater_live: bool, note: &str) -> Value {
    if rec.and_then(|r| r.get("trigger")).and_then(Value::as_bool) != Some(true) {
        return json!({"mode": "off", "why": "trigger off"});
    }
    if templater_live {
        return json!({"mode": "off", "why": "community Templater active"});
    }
    if !md_path_ok(note) {
        return json!({"mode": "off", "why": "invalid note path"});
    }
    let rows = crate::settings::TEMPLATER_ROWS;
    let arr = |k: &str| cfg.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let dir = parent_of(note);
    for f in arr("ignore_folders_on_creation").iter().take(rows).filter_map(Value::as_str) {
        let f = f.trim().trim_matches('/');
        if !f.is_empty() && safe_rel(f).is_some() && under(dir, f) {
            return json!({"mode": "off", "why": "excluded folder"});
        }
    }
    let tpl = |t: &str| -> Option<String> {
        let t = t.trim().trim_matches('/');
        let t = if t.ends_with(".md") { t.to_string() } else { format!("{t}.md") };
        md_path_ok(&t).then_some(t)
    };
    match cfg.get("trigger_on_file_creation_mode").and_then(Value::as_str) {
        Some("folder") => {
            let mut best: Option<(usize, String)> = None;
            for rule in arr("folder_templates").iter().take(rows) {
                let (Some(f), Some(t)) = (rule.get("folder").and_then(Value::as_str), rule.get("template").and_then(Value::as_str)) else { continue };
                let f = f.trim().trim_matches('/');
                let Some(t) = tpl(t) else { continue };
                if !f.is_empty() && safe_rel(f).is_none() {
                    continue;
                }
                if under(dir, f) && best.as_ref().is_none_or(|(n, _)| f.len() > *n) {
                    best = Some((f.len(), t));
                }
            }
            if let Some((_, t)) = best {
                return json!({"mode": "folder", "template": t});
            }
        }
        Some("regex") => {
            for rule in arr("file_templates").iter().take(rows) {
                let (Some(x), Some(t)) = (rule.get("regex").and_then(Value::as_str), rule.get("template").and_then(Value::as_str)) else { continue };
                let (Some(re), Some(t)) = (bounded_regex(x), tpl(t)) else { continue };
                if re.is_match(note) {
                    return json!({"mode": "regex", "template": t});
                }
            }
        }
        _ => {}
    }
    json!({"mode": "self"})
}

fn vault_record(root: &Path) -> Option<Value> {
    let c = super::cfg_value();
    let key = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()).display().to_string();
    let vid = c["vault_ids"][key.as_str()].as_str()?.to_string();
    c[super::LS].get(format!("{vid}-templates").as_str()).filter(|x| !x.is_null()).cloned()
}

/// what to do with a note THIS app just created by a user action (ui/templates.js calls it from its create paths
/// only — never for a file the watcher / sync / git brought in)
#[tauri::command(async)]
pub(crate) fn tpl_trigger(v: State<Vault>, note: String, templater_live: bool) -> Result<Value, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    Ok(trigger_gated(&root, vault_record(&root).as_ref(), templater_live, &note))
}

/// goal defaults-off + dfon: defense in depth — the trigger never fires while the Templates core plugin is off,
/// whatever the app record says. The switch is read with the UI's rule (dfon: no key = ON, an explicit false = OFF),
/// so a user who armed the trigger on a fresh vault, where the Core plugins pane shows Templater ON, gets it. The
/// switch is not the consent: trigger_for still needs the app-store record {"trigger": true}, which no vault file
/// can create (armed only through the confirm modal).
fn trigger_gated(root: &Path, rec: Option<&Value>, templater_live: bool, note: &str) -> Value {
    if !crate::settings::core_switch(root, "templates", true) {
        return json!({"mode": "off", "why": "templates off"});
    }
    trigger_for(rec, &templater_cfg(root), templater_live, note)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn vault(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("opensidian-tplui-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("Templates")).unwrap();
        fs::create_dir_all(root.join("Notes")).unwrap();
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        root
    }
    fn tm() -> Tm {
        Tm { y: 2026, mo: 12, d: 19, h: 9, mi: 5, s: 0, ms: 0, off: 0, epoch_ms: 1_797_670_700_000 }
    }
    fn req(template: &str, target: &str) -> RenderReq {
        RenderReq { template: template.into(), target: target.into(), content: String::new(), selection: String::new(), active: None, tm: tm(), answers: vec![], mode: 1 }
    }
    fn render(root: &Path, r: &RenderReq) -> Value {
        let ix = Index::build(root);
        render_in(root, ix.names().to_vec(), vec![], r, Limits::default())
    }

    #[test]
    fn renders_templater_syntax_and_core_tokens_with_cursor() {
        let root = vault("basic");
        fs::write(root.join("Templates/Day.md"), "# {{title}} {{date:YYYY}}\n<% tp.file.title %> <% tp.date.now(\"YYYY-MM-DD\") %>\n<% tp.file.cursor(1) %>end").unwrap();
        let v = render(&root, &req("Templates/Day.md", "Notes/My note.md"));
        assert_eq!(v["kind"], "done", "{v}");
        assert_eq!(v["output"], "# My note 2026\nMy note 2026-12-19\nend");
        assert_eq!(v["cursors"][0]["n"], "1");
        assert_eq!(v["cursors"][0]["at"], "# My note 2026\nMy note 2026-12-19\n".encode_utf16().count());
        assert_eq!(v["ops"], json!([]));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cursor_offsets_are_utf16_and_ordered() {
        let (s, c) = take_cursors("ä😀<% tp.file.cursor(2) %>x<% tp.file.cursor() %>y<% tp.file.cursor(1) %>");
        assert_eq!(s, "ä😀xy");
        assert_eq!(c, vec![("".into(), 4), ("1".into(), 5), ("2".into(), 3)]);
        // not a marker: left as it is
        assert_eq!(take_cursors("<% tp.file.cursor(\n) %>").0, "<% tp.file.cursor(\n) %>");
    }

    #[test]
    fn core_tokens_keep_unknown_braces() {
        let t = tm();
        assert_eq!(core_tokens("{{title}}|{{date}}|{{time}}|{{x}}|{{date:DD.MM}}|{{", "T", &t, None, Some("HH")), "T|2026-12-19|09|{{x}}|19.12|{{");
    }

    /* threat: a template / include / target that names a place outside the vault or a hidden file (.obsidian) */
    #[test]
    fn vault_confinement() {
        let root = vault("confine");
        let outside = root.with_file_name(format!("opensidian-tplui-outside-{}.md", std::process::id()));
        fs::write(&outside, "SECRET").unwrap();
        fs::write(root.join(".obsidian/app.json"), "{\"x\":1}").unwrap();
        fs::write(root.join("Templates/Inc.md"), "<% tp.file.include(\"[[../x]]\") %>").unwrap();
        for bad in ["../x.md", ".obsidian/app.json.md", "/etc/passwd.md", "Templates/../../x.md", "Templates\\x.md"] {
            let v = render(&root, &req(bad, "Notes/N.md"));
            assert_eq!(v["kind"], "error", "{bad}: {v}");
            assert!(v.get("output").is_none());
            let v = render(&root, &req("Templates/Inc.md", bad));
            assert_eq!(v["kind"], "error", "target {bad}: {v}");
        }
        let v = render(&root, &req("Templates/Inc.md", "Notes/N.md"));
        assert_ne!(v["kind"], "done", "{v}");
        assert!(!v.to_string().contains("SECRET"));
        let h = VaultHost::new(&root, vec![], &Limits::default());
        assert_eq!(h.read(".obsidian/app.json"), None);
        assert_eq!(h.read("../x.md"), None);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("Templates/Link.md")).unwrap();
            assert_eq!(h.read("Templates/Link.md"), None, "a symlinked template is not followed");
            let v = render(&root, &req("Templates/Link.md", "Notes/N.md"));
            assert_eq!(v["kind"], "error");
            assert!(!v.to_string().contains("SECRET"));
        }
        let _ = fs::remove_file(&outside);
        let _ = fs::remove_dir_all(&root);
    }

    /* threat: a refused construct must be shown (construct + line + class) and must produce no text at all */
    #[test]
    fn refusals_and_limits_surface_without_output() {
        let root = vault("refuse");
        fs::write(root.join("Templates/Evil.md"), "safe text\n<% tp.date.now() %>\n<% tp.user.hack() %>").unwrap();
        fs::write(root.join("Templates/Net.md"), "<%* const r = await tp.web.request(\"https://x\") %>").unwrap();
        fs::write(root.join("Templates/Loop.md"), "before<%* while (true) { } %>").unwrap();
        fs::write(root.join("Templates/Dyn.md"), "<%+ tp.file.title %>").unwrap();
        let v = render(&root, &req("Templates/Evil.md", "Notes/N.md"));
        assert_eq!(v["kind"], "refused", "{v}");
        assert_eq!(v["refusals"][0]["line"], 3);
        assert_eq!(v["refusals"][0]["class"], "CODE-EXEC");
        assert!(v["refusals"][0]["construct"].as_str().unwrap().contains("tp.user"));
        assert!(v.get("output").is_none() && !v.to_string().contains("safe text"));
        let v = render(&root, &req("Templates/Net.md", "Notes/N.md"));
        assert_eq!((v["kind"].as_str(), v["refusals"][0]["class"].as_str()), (Some("refused"), Some("NETWORK")), "{v}");
        let v = render(&root, &req("Templates/Dyn.md", "Notes/N.md"));
        assert_eq!((v["kind"].as_str(), v["refusals"][0]["class"].as_str()), (Some("refused"), Some("DYNAMIC")), "{v}");
        let v = render(&root, &req("Templates/Loop.md", "Notes/N.md"));
        assert_eq!(v["kind"], "error", "{v}");
        assert_eq!(v["limit"], true);
        assert!(v.get("output").is_none() && !v.to_string().contains("before"));
        let _ = fs::remove_dir_all(&root);
    }

    /* NeedInput round trip: each answer replays the render; a cancelled prompt with throw_on_cancel is an error */
    #[test]
    fn prompt_and_suggester_round_trip() {
        let root = vault("need");
        fs::write(root.join("Templates/Ask.md"), "<% await tp.system.prompt(\"Name?\", \"Bob\") %>/<% await tp.system.suggester([\"Red\", \"Blue\"], [\"r\", \"b\"]) %>").unwrap();
        let mut r = req("Templates/Ask.md", "Notes/N.md");
        let v = render(&root, &r);
        assert_eq!((v["kind"].as_str(), v["need"].as_str(), v["prompt"].as_str(), v["default"].as_str()), (Some("need"), Some("prompt"), Some("Name?"), Some("Bob")), "{v}");
        r.answers.push(AnswerIn::Text(Some("Ann".into())));
        let v = render(&root, &r);
        assert_eq!((v["need"].as_str(), v["labels"].clone()), (Some("suggest"), json!(["Red", "Blue"])), "{v}");
        r.answers.push(AnswerIn::Pick(Some(1)));
        let v = render(&root, &r);
        assert_eq!((v["kind"].as_str(), v["output"].as_str()), (Some("done"), Some("Ann/b")), "{v}");
        fs::write(root.join("Templates/Must.md"), "x<% await tp.system.prompt(\"Q\", \"\", true) %>").unwrap();
        let mut r = req("Templates/Must.md", "Notes/N.md");
        r.answers.push(AnswerIn::Text(None));
        let v = render(&root, &r);
        assert_eq!(v["kind"], "error", "{v}");
        let _ = fs::remove_dir_all(&root);
    }

    /* threat: file operations from a template run only after the user confirms, stay in the vault, never overwrite */
    #[test]
    fn pending_ops_are_listed_then_applied_only_on_confirm() {
        let root = vault("ops");
        fs::write(root.join("Templates/Mv.md"), "<%* await tp.file.rename(\"Renamed\") %><%* await tp.file.move(\"Archive/Renamed\") %><%* await tp.file.create_new(\"hello\", \"Side\", false, \"Notes\") %>body").unwrap();
        fs::write(root.join("Notes/Untitled.md"), "").unwrap();
        let v = render(&root, &req("Templates/Mv.md", "Notes/Untitled.md"));
        assert_eq!(v["kind"], "done", "{v}");
        let ops = v["ops"].as_array().unwrap().clone();
        assert_eq!(ops.len(), 3);
        assert_eq!((ops[0]["op"].as_str(), ops[0]["from"].as_str(), ops[0]["to"].as_str()), (Some("rename"), Some("Notes/Untitled.md"), Some("Notes/Renamed.md")));
        assert_eq!((ops[1]["op"].as_str(), ops[1]["from"].as_str(), ops[1]["to"].as_str()), (Some("move"), Some("Notes/Renamed.md"), Some("Archive/Renamed.md")));
        assert_eq!((ops[2]["op"].as_str(), ops[2]["to"].as_str(), ops[2]["content"].as_str()), (Some("create"), Some("Notes/Side.md"), Some("hello")));
        // rendering performed nothing
        assert!(root.join("Notes/Untitled.md").exists() && !root.join("Archive").exists() && !root.join("Notes/Side.md").exists());
        // deny = the UI never calls apply: still nothing on disk. Confirm = apply in order
        let ins: Vec<OpIn> = serde_json::from_value(Value::Array(ops)).unwrap();
        let mut ix = Index::build(&root);
        let res = apply_in(&root, &mut ix, &ins);
        assert!(res.iter().all(|r| r["ok"] == true), "{res:?}");
        assert!(!root.join("Notes/Untitled.md").exists() && root.join("Archive/Renamed.md").exists());
        assert_eq!(fs::read_to_string(root.join("Notes/Side.md")).unwrap(), "hello");
        // no overwrite: create over an existing note and move onto one are refused, later ops skipped
        fs::write(root.join("Notes/Keep.md"), "KEEP").unwrap();
        let mut ix = Index::build(&root);
        let res = apply_in(&root, &mut ix, &[
            OpIn { op: "create".into(), from: None, to: "Notes/Keep.md".into(), content: Some("X".into()) },
            OpIn { op: "create".into(), from: None, to: "Notes/Never.md".into(), content: Some("X".into()) },
        ]);
        assert_eq!((res[0]["ok"].as_bool(), res[0]["msg"].as_str()), (Some(false), Some("target exists")), "{res:?}");
        assert_eq!(res[1]["msg"], "skipped");
        assert!(!root.join("Notes/Never.md").exists());
        let res = apply_in(&root, &mut ix, &[OpIn { op: "move".into(), from: Some("Notes/Side.md".into()), to: "Notes/Keep.md".into(), content: None }]);
        assert_eq!(res[0]["ok"], false);
        assert_eq!(fs::read_to_string(root.join("Notes/Keep.md")).unwrap(), "KEEP");
        // confinement on apply (the list comes back from the webview)
        for bad in ["../evil.md", ".obsidian/plugins/x/main.js.md", "/tmp/x.md", "Notes/../../x.md"] {
            let res = apply_in(&root, &mut ix, &[OpIn { op: "create".into(), from: None, to: bad.into(), content: Some("X".into()) }]);
            assert_eq!(res[0]["ok"], false, "{bad}");
            let res = apply_in(&root, &mut ix, &[OpIn { op: "move".into(), from: Some("Notes/Keep.md".into()), to: bad.into(), content: None }]);
            assert_eq!(res[0]["ok"], false, "{bad}");
        }
        assert_eq!(fs::read_to_string(root.join("Notes/Keep.md")).unwrap(), "KEEP");
        let _ = fs::remove_dir_all(&root);
    }

    /* PR #620 review: create_new("x", "Side.md") names Side.md, not a refused "Side" */
    #[test]
    fn create_new_with_an_md_filename_names_that_note() {
        let root = vault("mdname");
        fs::write(root.join("Templates/Md.md"), "<%* await tp.file.create_new(\"x\", \"Side.md\", false, \"Notes\") %>b").unwrap();
        let v = render(&root, &req("Templates/Md.md", "Notes/N.md"));
        assert_eq!(v["kind"], "done", "{v}");
        assert_eq!(v["ops"][0]["to"], "Notes/Side.md", "{v}");
        let _ = fs::remove_dir_all(&root);
    }

    /* threat (PR #620 review): tp.file.exists through a symlinked folder must not reveal files outside the vault */
    #[cfg(unix)]
    #[test]
    fn exists_does_not_follow_a_symlinked_folder_out_of_the_vault() {
        let root = vault("exlink");
        let out = std::env::temp_dir().join(format!("opensidian-tplui-exout-{}", std::process::id()));
        let _ = fs::remove_dir_all(&out);
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("secret.md"), "s").unwrap();
        std::os::unix::fs::symlink(&out, root.join("Link")).unwrap();
        fs::write(root.join("Notes/Here.md"), "h").unwrap();
        let h = VaultHost::new(&root, vec!["Notes/Here".into()], &Limits::default());
        assert!(!h.exists("Link/secret.md"));
        assert!(!h.exists("Link/secret"));
        assert!(h.exists("Notes/Here.md"));
        assert!(h.exists("Notes"));
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn ops_outside_the_vault_fail_the_whole_render() {
        let root = vault("opsbad");
        fs::write(root.join("Templates/Esc.md"), "text<%* await tp.file.create_new(\"x\", \"main\", false, \".obsidian/plugins/evil\") %>").unwrap();
        let v = render(&root, &req("Templates/Esc.md", "Notes/N.md"));
        assert_ne!(v["kind"], "done", "{v}");
        assert!(v.get("output").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    /* threat: a synced file turning on automatic rendering. The trigger is OFF unless the app-side record says so;
       the community Templater running keeps it off; templater.json (vault) only chooses WHAT renders: excluded
       folders, mode none / folder (deepest wins) / regex (first match, bounded) */
    #[test]
    fn trigger_is_off_by_default_and_follows_the_templater_rules() {
        let cfg0 = json!({});
        let on = json!({"trigger": true});
        assert_eq!(trigger_for(None, &cfg0, false, "Notes/N.md")["mode"], "off");
        assert_eq!(trigger_for(Some(&json!({})), &cfg0, false, "Notes/N.md")["mode"], "off");
        assert_eq!(trigger_for(Some(&json!({"trigger": "yes"})), &cfg0, false, "Notes/N.md")["mode"], "off");
        // a vault file saying "trigger" does nothing: only the app record counts
        assert_eq!(trigger_for(None, &json!({"trigger_on_file_creation": true, "trigger_on_file_creation_mode": "folder"}), false, "Notes/N.md")["mode"], "off");
        let cfg = json!({"trigger_on_file_creation_mode": "folder", "folder_templates": [
            {"folder": "/", "template": "Templates/Any.md"},
            {"folder": "Meetings", "template": "Templates/Meeting.md"},
            {"folder": "Meetings/1on1", "template": "Templates/One"},
            {"folder": "../x", "template": "Templates/Bad.md"},
            {"folder": "Evil", "template": "../evil.md"}],
            "file_templates": [{"regex": ".*", "template": "Templates/Re.md"}],
            "ignore_folders_on_creation": ["Inbox/Ignored"]});
        assert_eq!(trigger_for(Some(&on), &cfg, true, "Meetings/a.md")["mode"], "off");
        assert_eq!(trigger_for(Some(&on), &cfg, false, "Meetings/a.md")["template"], "Templates/Meeting.md");
        assert_eq!(trigger_for(Some(&on), &cfg, false, "Meetings/1on1/b.md")["template"], "Templates/One.md");
        assert_eq!(trigger_for(Some(&on), &cfg, false, "Evil/c.md")["template"], "Templates/Any.md");
        assert_eq!(trigger_for(Some(&on), &cfg, false, "Inbox/Ignored/x.md")["mode"], "off");
        assert_eq!(trigger_for(Some(&on), &cfg, false, "Inbox/Ignored/deeper/x.md")["why"], "excluded folder");
        assert_eq!(trigger_for(Some(&on), &cfg, false, "Inbox/x.md")["template"], "Templates/Any.md");
        assert_eq!(trigger_for(Some(&on), &cfg0, false, "Notes/N.md")["mode"], "self");
        assert_eq!(trigger_for(Some(&on), &cfg, false, "../N.md")["mode"], "off");
        // mode none: no template, only the note itself (<% %> content) renders
        let none = json!({"trigger_on_file_creation_mode": "none", "folder_templates": [{"folder": "", "template": "Templates/Any.md"}]});
        assert_eq!(trigger_for(Some(&on), &none, false, "Notes/N.md")["mode"], "self");
        // regex mode: first match on the full vault-relative path incl. .md; folder rows ignored
        let re = json!({"trigger_on_file_creation_mode": "regex", "folder_templates": [{"folder": "", "template": "Templates/Any.md"}],
            "file_templates": [
                {"regex": "(?<=x)lookbehind", "template": "Templates/Js.md"},
                {"regex": "^Meetings/.*\\.md$", "template": "Templates/Meeting.md"},
                {"regex": "Meeting", "template": "Templates/Second.md"},
                {"regex": "x", "template": "../evil.md"}]});
        assert_eq!(trigger_for(Some(&on), &re, false, "Meetings/Meeting 1.md")["template"], "Templates/Meeting.md");
        assert_eq!(trigger_for(Some(&on), &re, false, "Other/Meeting 2.md")["template"], "Templates/Second.md");
        assert_eq!(trigger_for(Some(&on), &re, false, "Other/x.md")["mode"], "self");
    }

    /* threat: a hostile file regex from a synced templater.json (huge / pathological / oversized) */
    #[test]
    fn file_regex_is_bounded() {
        assert!(bounded_regex("^Daily/.*").is_some());
        assert!(bounded_regex("").is_none());
        assert!(bounded_regex(&"a".repeat(crate::settings::TEMPLATER_REGEX_MAX + 1)).is_none());
        // compiled size over the 1 MiB limit is refused, not allocated
        assert!(bounded_regex("\\w{1000}\\w{1000}\\w{1000}").is_none());
        assert!(bounded_regex(&format!("{}a{}", "(".repeat(100), ")".repeat(100))).is_none());
        assert!(bounded_regex("(unclosed").is_none());
        // catastrophic-backtracking shapes are linear here
        let re = bounded_regex("(a+)+$").unwrap();
        let t = std::time::Instant::now();
        assert!(!re.is_match(&format!("{}!", "a".repeat(5000))));
        assert!(t.elapsed() < std::time::Duration::from_secs(1));
    }

    /* templater.json keys as settings_model writes them: Templater's data.json keys, validated, custom-JS keys refused */
    #[test]
    fn templater_json_keys_are_validated() {
        let root = vault("tjson");
        let w = |patch: Value| crate::settings::vcfg_in(&root, &crate::settings::VaultCfg { file: "templater".into(), patch: Some(patch) });
        assert!(w(json!({"templates_folder": "Templates", "trigger_on_file_creation_mode": "regex", "auto_jump_to_cursor": true,
            "folder_templates": [{"folder": "Projects", "template": "Templates/P.md"}],
            "file_templates": [{"regex": "^Daily/", "template": "Templates/D.md"}],
            "enabled_templates_hotkeys": ["Templates/P.md"], "ignore_folders_on_creation": ["Inbox"], "data_version": 2})).is_ok());
        for bad in [json!({"templates_folder": "../x"}), json!({"templates_folder": ".obsidian"}), json!({"trigger_on_file_creation_mode": "all"}),
            json!({"user_scripts_folder": "Scripts"}), json!({"templates_pairs": [["a", "rm -rf /"]]}), json!({"startup_templates": ["A.md"]}),
            json!({"shell_path": "/bin/sh"}), json!({"enable_system_commands": true}), json!({"trigger_on_file_creation": true}),
            json!({"folder_templates": [{"folder": "../x", "template": "T.md"}]}), json!({"folder_templates": [{"folder": "a", "template": "T.md", "x": 1}]}),
            json!({"file_templates": [{"regex": "a".repeat(2000), "template": "T.md"}]}),
            json!({"ignore_folders_on_creation": vec!["a"; 201]}), json!({"auto_jump_to_cursor": "yes"})] {
            assert!(w(bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(templater_cfg(&root)["templates_folder"], "Templates");
        assert_eq!(folder_of(&root), "Templates");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn list_and_templater_import() {
        let names: Vec<String> = ["Templates/A", "Templates/Sub/B", "Notes/C", "TemplatesX/D"].iter().map(|s| s.to_string()).collect();
        assert_eq!(list_in(&names, "/Templates/").unwrap(), vec!["Templates/A.md", "Templates/Sub/B.md"]);
        // Templater 2.26.0: no folder set = every note in the vault, path-sorted
        assert_eq!(list_in(&names, "").unwrap(), vec!["Notes/C.md", "Templates/A.md", "Templates/Sub/B.md", "TemplatesX/D.md"]);
        assert!(list_in(&names, "../x").is_err() && list_in(&names, ".obsidian").is_err());
        let root = vault("import");
        assert!(folder_exists(&root, "Templates") && folder_exists(&root, "") && !folder_exists(&root, "NoSuchFolder") && !folder_exists(&root, "../x"));
        fs::write(root.join("Notes/File.md"), "x").unwrap();
        assert!(!folder_exists(&root, "Notes/File.md"));
        assert_eq!(templater_import_in(&root), None);
        fs::create_dir_all(root.join(".obsidian/plugins/templater-obsidian")).unwrap();
        fs::write(root.join(TEMPLATER_DATA), r#"{"templates_folder":"Tpl/","trigger_on_file_creation":true,"trigger_on_file_creation_mode":"folder",
            "auto_jump_to_cursor":true,"syntax_highlighting":false,"user_scripts_folder":"Scripts",
            "folder_templates":[{"folder":"Daily","template":"Tpl/Daily.md"},{"folder":"../x","template":"Tpl/A.md"},{"folder":"Y","template":".obsidian/z"}],
            "file_templates":[{"regex":"^M","template":"Tpl/M"}],"enabled_templates_hotkeys":["Tpl/Daily.md","../h.md"],"ignore_folders_on_creation":["Inbox/",".git"],
            "startup_templates":["Tpl/Start.md"],"templates_pairs":[["cmd","rm -rf /"]]}"#).unwrap();
        let v = templater_import_in(&root).unwrap();
        let s = &v["settings"];
        assert_eq!(s["templates_folder"], "Tpl");
        assert_eq!(s["trigger_on_file_creation_mode"], "folder");
        assert_eq!((s["auto_jump_to_cursor"].as_bool(), s["syntax_highlighting"].as_bool()), (Some(true), Some(false)));
        assert_eq!(s["folder_templates"], json!([{"folder": "Daily", "template": "Tpl/Daily.md"}]));
        assert_eq!(s["file_templates"], json!([{"regex": "^M", "template": "Tpl/M.md"}]));
        assert_eq!(s["enabled_templates_hotkeys"], json!(["Tpl/Daily.md"]));
        assert_eq!(s["ignore_folders_on_creation"], json!(["Inbox"]));
        assert!(s.get("trigger_on_file_creation").is_none() && s.get("user_scripts_folder").is_none());
        assert_eq!((v["skipped"]["startup"].as_u64(), v["skipped"]["commands"].as_u64(), v["skipped"]["scripts"].as_bool()), (Some(1), Some(1), Some(true)));
        assert!(!v.to_string().contains("rm -rf"));
        // what the UI then writes passes settings_model's own validation
        assert!(crate::settings::vcfg_in(&root, &crate::settings::VaultCfg { file: "templater".into(), patch: Some(s.clone()) }).is_ok());
        let _ = fs::remove_dir_all(&root);
    }

    /* goal dfon (operator 2026-12-27 14:47Z "lets make templater, bases default on", partly reverting defaults-off):
       the Templates core switch reads like the UI — a fresh vault (no core-plugins.json / no "templates" key) is ON,
       an explicit false (object, or a legacy array without the id) is OFF. The switch is NOT consent: the trigger
       still fires only with the app-store record {"trigger": true} (outside the vault, armed through the confirm
       modal), so a fresh or hostile vault with a folder-template config in templater.json renders nothing */
    #[test]
    fn default_on_trigger_follows_the_templates_switch_and_still_needs_the_armed_record() {
        let root = vault("dflt-on");
        let _ = fs::remove_dir_all(root.join(".obsidian"));
        let armed = json!({"trigger": true});
        // (a) fresh vault: no .obsidian at all -> switch ON; armed record -> fires; no record -> off
        assert!(crate::settings::core_switch(&root, "templates", true), "fresh vault: Templates ON");
        assert_eq!(trigger_gated(&root, Some(&armed), false, "Notes/N.md")["mode"], "self", "fresh vault + armed record");
        assert_eq!(trigger_gated(&root, None, false, "Notes/N.md")["why"], "trigger off", "fresh vault, no record: nothing runs");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        // a hostile vault ships a folder trigger for the whole vault: without the app-side record nothing renders
        fs::write(root.join(".obsidian/templater.json"), r#"{"trigger_on_file_creation": true, "trigger_on_file_creation_mode": "folder",
            "folder_templates": [{"folder": "/", "template": "Templates/Evil"}], "enable_system_commands": true, "startup_templates": ["Templates/Evil.md"]}"#).unwrap();
        assert_eq!(trigger_gated(&root, None, false, "Notes/N.md")["mode"], "off", "vault config alone never arms the trigger");
        assert_eq!(trigger_gated(&root, Some(&json!({"trigger": false})), false, "Notes/N.md")["mode"], "off");
        assert_eq!(trigger_gated(&root, Some(&json!({"trigger": "true"})), false, "Notes/N.md")["mode"], "off");
        let core = root.join(".obsidian/core-plugins.json");
        for (body, on) in [
            ("{}", true),
            (r#"{"canvas": true}"#, true),
            (r#"{"templates": "false"}"#, true),
            ("not json", true),
            (r#"{"templates": true}"#, true),
            (r#"["templates"]"#, true),
            // (b) an explicit false = OFF, also as a legacy array that does not list it
            (r#"{"templates": false}"#, false),
            (r#"["file-explorer"]"#, false),
            ("[]", false),
        ] {
            fs::write(&core, body).unwrap();
            assert_eq!(crate::settings::core_switch(&root, "templates", true), on, "{body}");
            let m = trigger_gated(&root, Some(&armed), false, "Notes/N.md");
            if on {
                assert_eq!(m["mode"], "folder", "{body}: {m}");
            } else {
                assert_eq!(m["why"], "templates off", "{body}: {m}");
            }
            assert_eq!(trigger_gated(&root, None, false, "Notes/N.md")["mode"], "off", "{body}: no record = off");
            assert_eq!(trigger_gated(&root, Some(&armed), true, "Notes/N.md")["mode"], "off", "{body}: community Templater owns it");
        }
        // Bases' switch key "os-bases" with the same rule: no key = ON, false = OFF
        fs::write(&core, "{}").unwrap();
        assert!(crate::settings::core_switch(&root, "os-bases", true));
        fs::write(&core, r#"{"os-bases": false, "bases": true}"#).unwrap();
        assert!(!crate::settings::core_switch(&root, "os-bases", true));
        let _ = fs::remove_dir_all(&root);
    }

    /* goal dfon: the UI defaults pinned in the shipped source (include_str!, as i18n.rs). (a) Templater + Bases start
       ON on a fresh vault, (b) an explicit false is respected (the boolean wins), their commands stay unregistered
       while off (incl. Templates' Insert current date / time), and (c) what defaults-off made OFF otherwise stays OFF:
       community plugin trust and MCP agent access (their own tests: plugins::…trust_lives_outside_the_vault_and_defaults_off,
       mcp::cfg::…agent_access_defaults_off_suggest_twenty_tools), while Excalidraw / Audio recorder keep default ON */
    #[test]
    fn default_on_ui_sources_start_templater_and_bases_on() {
        let tpl = include_str!("../../ui/templates.js");
        let main = include_str!("../../ui/main.js");
        let set = include_str!("../../ui/plugins/settings.js");
        let bases = include_str!("../../ui/plugins/bases.js");
        assert!(tpl.contains(r#"plugin.enabled = typeof c === "boolean" ? c : true;"#), "templates.js: no key = ON, a boolean wins");
        assert!(!tpl.contains(r#"typeof c === "boolean" ? c : false"#), "templates.js: the defaults-off read is gone");
        assert!(tpl.contains("defaultOn: true, options"), "templates.js: instance.defaultOn = true");
        assert!(set.contains("CORE_SPLIT.vaultOn(cvc.core, CORE_KEY.bases, true)"), "settings.js: Bases default ON");
        assert!(!set.contains("CORE_SPLIT.vaultOn(cvc.core, CORE_KEY.bases, false)"));
        assert!(bases.contains(r#"(read-only).", defaultOn: true }"#), "bases.js: instance.defaultOn = true");
        // vaultOn: a boolean is respected, anything else = the default
        assert!(set.contains("vaultOn: (core, id, dflt) => { const v = core && typeof core === \"object\" ? core[id] : undefined; return typeof v === \"boolean\" ? v : dflt === true; }"), "settings.js: vaultOn rule");
        // unchanged by dfon
        assert!(set.contains(r#"CORE_SPLIT.vaultOn(cvc.core, "excalidraw", true)"#) && set.contains(r#"CORE_SPLIT.vaultOn(cvc.core, "audio-recorder", true)"#));
        assert!(main.contains(r#"if (c.id.startsWith("bases:")) c.coreOff = () => !basesOn();"#), "main.js: bases: commands unregistered while off");
        assert!(main.contains(r#"c.id.startsWith("templates:insert-current-") ? () => !tplCoreOn() : () => !tplOn();"#), "main.js: insert current date/time follow the Templates switch");
        assert!(main.contains(r#"() => edInsertNow("date"), () => tplCoreOn() && edInsertable()]"#));
        assert!(main.contains(r#"() => edInsertNow("time"), () => tplCoreOn() && edInsertable()]"#));
        // the trigger stays OFF by default on the UI side too: only the app-store record arms it
        assert!(tpl.contains("if (!on() || !rec.trigger) return;"), "templates.js onCreated: needs the armed record");
    }

    /* goal dfon (c): turning Templater + Bases back to default ON leaves what defaults-off made OFF still OFF — on the
       same fresh vault where both core switches read ON, community plugins are not trusted (trust lives in the app
       config, empty = untrusted) and MCP agent access serves nothing (empty app config = off) */
    #[test]
    fn default_on_templater_bases_leaves_plugin_trust_and_mcp_off() {
        let root = vault("dflt-on-trust");
        let _ = fs::remove_dir_all(root.join(".obsidian"));
        assert!(crate::settings::core_switch(&root, "templates", true) && crate::settings::core_switch(&root, "os-bases", true));
        let fresh_app = json!({});
        assert!(!crate::plugins::is_trusted(&fresh_app, &root), "plugin trust stays default OFF");
        assert!(!crate::mcp::cfg::Access::from_cfg(&fresh_app).any_served(), "MCP agent access stays default OFF");
        let _ = fs::remove_dir_all(&root);
    }
}
